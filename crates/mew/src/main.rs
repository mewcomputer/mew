#[cfg(target_os = "linux")]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(unix)]
use anyhow::Context;
use anyhow::Result;
use clap::{CommandFactory, Parser};

mod cli;
mod commands;
mod config_editor;
mod runtime;
mod setup;
mod version;

use cli::*;

use setup::providers::{resolve_model_opt, resolve_provider};

use commands::funfact::funfact_cmd;
use commands::run::{resolve_mode, run_cmd};
use commands::tui::{chat_cmd, chat_with_daemon};

/// Ask the user a yes/no question on stderr. Returns:
/// - `Some(true)` / `Some(false)` for explicit y/n.
/// - `None` if stdin isn't a TTY (e.g. piped / CI) or the read fails —
///   callers should treat None as "can't ask, bail out".
pub(crate) fn prompt_yn(question: &str) -> Option<bool> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return None;
    }
    eprint!("{} [y/N] ", question);
    let _ = std::io::stderr().flush();
    let mut input = String::new();
    if std::io::stdin().read_line(&mut input).is_err() {
        return None;
    }
    match input.trim().to_lowercase().as_str() {
        "y" | "yes" => Some(true),
        "" | "n" | "no" => Some(false),
        _ => None,
    }
}

/// Detect persisted state that references providers/models no longer in
/// the active config, prompt the user to heal, and act on their answer.
/// Called once at startup, before subcommand dispatch.
fn startup_state_health_check(cfg: &mew_config::Config, state: &mew_config::State) -> Result<()> {
    let issues = mew_config::validate_state(cfg, state);
    if issues.is_empty() {
        return Ok(());
    }

    eprintln!(
        "Warning: state.toml at {} contains unrecognized values:",
        mew_config::state_file_path().display()
    );
    for issue in &issues {
        eprintln!("  - {}", issue);
    }
    eprintln!(
        "These were probably written by an older or partial run. Healing will clear the invalid fields (keeping theme, sidebar, and plugin preferences) and back up the current file."
    );

    match prompt_yn("Heal state.toml now?") {
        Some(true) => {
            let backup = mew_config::backup_state_file()?;
            let healed = mew_config::heal_state(cfg, state);
            mew_config::save_state(&healed)?;
            eprintln!(
                "Healed. Backup saved to {}.",
                backup.file_name().unwrap_or_default().to_string_lossy()
            );
            Ok(())
        }
        Some(false) => {
            eprintln!(
                "Exiting without changes. Fix state.toml manually, or rerun and accept the heal."
            );
            std::process::exit(0);
        }
        None => {
            // Non-interactive session (piped stdin, CI, etc.). We can't ask,
            // and silently dropping the bogus values would mask the problem
            // from the user. Surface the issues and exit with a distinct
            // code so scripts can detect the situation.
            eprintln!("Non-interactive session — cannot prompt. Re-run from a terminal to heal.");
            std::process::exit(2);
        }
    }
}

fn main() -> Result<()> {
    dotenvy::dotenv().ok();

    // Parse CLI args in a sync context — before any tokio runtime starts.
    // This lets us handle --stop and --background before the runtime's FDs
    // exist, so daemonize()'s dup2 calls can't clobber tokio internals.
    let cli = Cli::parse();

    // Handle --stop before anything else: read PID, send SIGTERM, exit.
    if let Some(Commands::Daemon {
        stop: true,
        pidfile,
        ..
    }) = &cli.command
    {
        let pidfile = pidfile
            .clone()
            .unwrap_or_else(commands::daemon::default_pidfile);
        return commands::daemon::stop_daemon(&pidfile);
    }

    // Handle --status before anything else: print the daemon report and
    // exit with its running state (0 running / 1 not). Kept off the tokio
    // runtime; it only reads files and probes a pid.
    if let Some(Commands::Daemon {
        status: true,
        pidfile,
        ..
    }) = &cli.command
    {
        let pidfile = pidfile
            .clone()
            .unwrap_or_else(commands::daemon::default_pidfile);
        let (running, report) = commands::daemon::status_daemon(std::path::Path::new(&pidfile))?;
        print!("{report}");
        std::process::exit(if running { 0 } else { 1 });
    }

    // Handle --background: double-fork + setsid before the runtime starts.
    // The parent exits immediately; the child continues into the runtime.
    // Returns true if we daemonized (and already inited tracing).
    let daemonized = if let Some(Commands::Daemon {
        background: true,
        log,
        pidfile,
        socket,
        port,
        #[cfg(feature = "iroh")]
        iroh,
        #[cfg(feature = "iroh")]
        remote,
        ..
    }) = &cli.command
    {
        #[cfg(feature = "iroh")]
        let is_iroh = *iroh;
        #[cfg(feature = "iroh")]
        let is_remote = *remote;
        #[cfg(not(feature = "iroh"))]
        let is_iroh = false;
        #[cfg(not(feature = "iroh"))]
        let is_remote = false;

        // Pre-daemonize socket liveness check — error reaches the terminal.
        // Only guard the Unix socket if this daemon will actually bind one;
        // `--iroh` and TCP-only (`--port` without `--socket`) modes do not.
        if (!is_iroh || is_remote) && (socket.is_some() || port.is_none()) {
            let socket_path = socket
                .clone()
                .unwrap_or_else(commands::daemon::default_socket_path);
            mew_daemon::check_socket_liveness(&socket_path)?;
        }

        let pidfile = pidfile
            .clone()
            .unwrap_or_else(commands::daemon::default_pidfile);
        commands::daemon::daemonize(log.as_deref(), &pidfile)?;
        true
    } else {
        false
    };

    // A desktop host may launch the daemon through a shell sidecar. Close
    // descriptors inherited from the host before Tokio creates its runtime;
    // otherwise the daemon can keep the host's listening sockets alive after
    // the desktop process exits.
    if matches!(&cli.command, Some(Commands::Daemon { .. })) {
        close_inherited_descriptors()?;
    }

    // Now safe to start the tokio runtime.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let result = runtime.block_on(async_main(cli, daemonized));
    if let Err(error) = &result {
        if let Some(interrupted) = error.downcast_ref::<commands::run::Interrupted>() {
            let status = 128 + interrupted.0;
            drop(runtime);
            std::process::exit(status);
        }
    }
    result
}

fn close_inherited_descriptors() -> Result<()> {
    #[cfg(unix)]
    for fd in mew_desktop_supervisor::inherited_descriptors()
        .context("list daemon's inherited descriptors")?
    {
        // The runtime has not started and the directory used to list
        // descriptors is already closed.
        unsafe { libc::close(fd) };
    }
    Ok(())
}

async fn async_main(cli: Cli, daemonized: bool) -> Result<()> {
    // Only init tracing here if daemonize() didn't already do it.
    if !daemonized {
        // In TUI mode (Run/Chat without --connect), redirect tracing to
        // a log file so log output doesn't corrupt the terminal display.
        // Daemon and non-TUI commands keep the default stderr writer.
        let is_tui = matches!(
            cli.command,
            Some(Commands::Run { .. }) | Some(Commands::Chat { connect: None, .. }) | None
        );
        if is_tui {
            let log_path = std::env::temp_dir().join(format!("mew-{}.log", std::process::id()));
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .map(std::io::BufWriter::new)
                .map_err(|e| {
                    anyhow::anyhow!("failed to open log file {}: {}", log_path.display(), e)
                })?;
            eprintln!("logging to {}", log_path.display());
            tracing_subscriber::fmt()
                .with_writer(std::sync::Mutex::new(file))
                .init();
        } else {
            // Diagnostics belong on stderr so stdout stays pure program
            // output for commands that pipe (`mew debug context --full`,
            // `mew config show`, ...). Mirrors the daemon's writer choice.
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .init();
        }
    }

    // Load runtime state for fallback defaults.
    let state = mew_config::load_state().unwrap_or_default();
    // Load config early so resolve_provider / resolve_model_opt can validate
    // persisted state values against the configured provider set before using
    // them. If the load fails (e.g. corrupt TOML), fall back to defaults —
    // subcommands re-load the config on their own.
    let cfg = mew_config::load().unwrap_or_default();

    // Heal persisted state if it references providers/models that no longer
    // exist in the active config. Interactive prompt; non-TTY exits 2.
    // Skip for subcommands that don't need an interactive provider selection
    // — state corruption shouldn't block `mew daemon` or `mew ext list`.
    let needs_provider_health_check = matches!(
        cli.command,
        Some(Commands::Run { .. }) | Some(Commands::Chat { .. }) | None
    );
    if needs_provider_health_check {
        startup_state_health_check(&cfg, &state)?;
    }

    match cli.command {
        Some(Commands::DesktopHost) => commands::desktop_host::run().await,
        Some(Commands::Run {
            provider,
            model,
            variant,
            raw,
            format,
            permissive,
            auto,
            auto_plus,
            dangerously_skip_permissions,
            prompt,
        }) => {
            let provider = resolve_provider(provider, &state, &cfg);
            let model = resolve_model_opt(model, &state, &cfg);
            run_cmd(
                cfg,
                provider,
                model,
                variant,
                raw,
                format,
                resolve_mode(permissive, auto, auto_plus, dangerously_skip_permissions),
                prompt,
            )
            .await
        }
        Some(Commands::Chat {
            provider,
            model,
            variant,
            raw,
            permissive,
            auto,
            auto_plus,
            dangerously_skip_permissions,
            connect,
            attach,
        }) => {
            let mode = resolve_mode(permissive, auto, auto_plus, dangerously_skip_permissions);
            if let Some(connect_url) = connect {
                chat_with_daemon(&connect_url, attach.as_deref()).await
            } else {
                let provider = resolve_provider(provider, &state, &cfg);
                let model = resolve_model_opt(model, &state, &cfg);
                chat_cmd(cfg, provider, model, variant, raw, mode).await
            }
        }
        Some(Commands::Daemon {
            socket,
            port,
            background: _,
            log: _,
            pidfile,
            stop: _,
            status: _,
            fake_provider,
            provider,
            model,
            raw,
            permissive,
            auto,
            auto_plus,
            dangerously_skip_permissions,
            #[cfg(feature = "iroh")]
            iroh,
            #[cfg(feature = "iroh")]
            remote,
        }) => {
            // --background and --stop are handled before the tokio runtime
            // starts (in main()). By the time we reach here, we're already
            // in the background daemon process (or running foreground).
            let provider = resolve_provider(provider, &state, &cfg);
            let model = resolve_model_opt(model, &state, &cfg);
            let mode = resolve_mode(permissive, auto, auto_plus, dangerously_skip_permissions);
            #[cfg(feature = "iroh")]
            if iroh && remote {
                anyhow::bail!("--iroh and --remote are mutually exclusive; use --remote for local plus authenticated remote access");
            }
            #[cfg(feature = "iroh")]
            if iroh {
                return commands::daemon::run_daemon_iroh(
                    fake_provider,
                    &provider,
                    model,
                    raw,
                    mode,
                    false,
                )
                .await;
            }
            #[cfg(feature = "iroh")]
            if remote {
                return commands::daemon::run_daemon_remote(
                    socket,
                    port,
                    fake_provider,
                    &provider,
                    model,
                    raw,
                    mode,
                )
                .await;
            }
            let daemon_pidfile = pidfile.unwrap_or_else(commands::daemon::default_pidfile);
            commands::daemon::run_daemon(
                socket,
                port,
                fake_provider,
                &provider,
                model,
                raw,
                mode,
                Some(daemon_pidfile),
            )
            .await
        }
        #[cfg(feature = "iroh")]
        Some(Commands::Pair) => commands::daemon::pair_cmd().await,
        Some(Commands::Auth { command }) => commands::auth::auth_cmd(command).await,
        Some(Commands::Funfact) => funfact_cmd(),
        None => {
            let provider = resolve_provider(None, &state, &cfg);
            let model = resolve_model_opt(None, &state, &cfg);
            chat_cmd(
                cfg,
                provider,
                model,
                None,
                false,
                mew_hooks::PermissionMode::Standard,
            )
            .await
        }
        Some(Commands::Config { command }) => {
            commands::config::config_cmd(command)?;
            Ok(())
        }
        Some(Commands::Debug { command }) => commands::debug::debug_cmd(command).await,
        Some(Commands::Completions { shell }) => {
            let shell = shell.as_deref().unwrap_or("");
            let shell = match shell.to_lowercase().as_str() {
                "bash" => clap_complete::Shell::Bash,
                "zsh" => clap_complete::Shell::Zsh,
                "fish" => clap_complete::Shell::Fish,
                "elvish" => clap_complete::Shell::Elvish,
                "powershell" | "pwsh" => clap_complete::Shell::PowerShell,
                "" => {
                    // Detect from environment
                    if let Some(shell_var) = std::env::var_os("SHELL") {
                        let shell_str = shell_var.to_string_lossy();
                        if shell_str.contains("zsh") {
                            clap_complete::Shell::Zsh
                        } else if shell_str.contains("fish") {
                            clap_complete::Shell::Fish
                        } else if shell_str.contains("elvish") {
                            clap_complete::Shell::Elvish
                        } else {
                            clap_complete::Shell::Bash
                        }
                    } else {
                        clap_complete::Shell::Bash
                    }
                }
                other => {
                    eprintln!("unknown shell: {other}");
                    eprintln!("supported: bash, zsh, fish, elvish, powershell");
                    std::process::exit(1);
                }
            };
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "mew", &mut std::io::stdout());
            Ok(())
        }
        Some(Commands::Theme { command }) => commands::theme::theme_cmd(command),
        Some(Commands::Ext { command }) => commands::ext::ext_cmd(command),
        Some(Commands::TuiCapture {
            script,
            interactive,
            screenshot_dir,
            mp4,
            fps,
            width,
            height,
            connect,
        }) => {
            commands::tui_capture::run(
                script.as_deref(),
                interactive,
                screenshot_dir.as_deref(),
                mp4.as_deref(),
                fps,
                width,
                height,
                connect.as_deref(),
            )
            .await
        }
    }
}

/// Session-level info exposed to plugins via the `config_read` callback.
/// Plugins can query `active_persona`. Updated when persona changes.
pub(crate) struct PluginInfo {
    pub(crate) active_persona: Option<String>,
}

#[cfg(test)]
#[path = "dispatch_table_tests.rs"]
mod dispatch_table_tests;
