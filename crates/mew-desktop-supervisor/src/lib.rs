//! Tauri-free daemon lifecycle management for native desktop clients.
//!
//! The supervisor owns only processes it starts. Explicit endpoints and
//! already-running daemons are attach-only and are never killed on shutdown.

use anyhow::{bail, Context, Result};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tungstenite::{client, Message};

mod shell_env;

#[cfg(unix)]
use std::os::unix::process::CommandExt;

/// Time allowed for an app-owned daemon to initialize before health checks fail.
pub const DAEMON_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonMode {
    LocalOwned,
    LocalExisting,
    RemoteWebSocket,
}

#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    pub explicit_url: Option<String>,
    pub daemon_binary: Option<PathBuf>,
    pub local_port: u16,
    pub remote_enabled: bool,
    pub startup_timeout: Duration,
    pub log_dir: Option<PathBuf>,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            explicit_url: None,
            daemon_binary: None,
            local_port: 0,
            remote_enabled: false,
            startup_timeout: DAEMON_STARTUP_TIMEOUT,
            log_dir: None,
        }
    }
}

impl SupervisorConfig {
    pub fn from_env() -> Result<Self> {
        let local_port = std::env::var("MEW_DESKTOP_DAEMON_PORT")
            .ok()
            .map(|value| parse_port(&value))
            .transpose()?
            .unwrap_or(0);
        Ok(Self {
            explicit_url: std::env::var("MEW_DESKTOP_DAEMON_URL")
                .ok()
                .map(|url| validate_websocket_url(&url).map(|_| url))
                .transpose()?,
            daemon_binary: std::env::var_os("MEW_DESKTOP_DAEMON_BINARY").map(PathBuf::from),
            local_port,
            remote_enabled: std::env::var("MEW_DESKTOP_REMOTE")
                .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
            ..Self::default()
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonEndpoint {
    pub websocket_url: String,
    pub mode: DaemonMode,
}

pub struct DesktopSupervisor {
    config: SupervisorConfig,
    endpoint: Option<DaemonEndpoint>,
    child: Arc<Mutex<Option<Child>>>,
}

#[derive(Clone)]
pub struct DaemonStartupCancellation {
    cancelled: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl DaemonStartupCancellation {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        shutdown_child(&self.child);
    }
}

impl DesktopSupervisor {
    pub fn startup_cancellation(&self) -> DaemonStartupCancellation {
        DaemonStartupCancellation {
            cancelled: Arc::new(AtomicBool::new(false)),
            child: self.child.clone(),
        }
    }

    pub fn connect_or_launch_with_cancellation(
        &mut self,
        cancellation: &DaemonStartupCancellation,
    ) -> Result<DaemonEndpoint> {
        self.connect_or_launch_inner(Some(cancellation))
    }

    pub fn new(config: SupervisorConfig) -> Self {
        Self {
            config,
            endpoint: None,
            child: Arc::new(Mutex::new(None)),
        }
    }

    pub fn endpoint(&self) -> Option<&DaemonEndpoint> {
        self.endpoint.as_ref()
    }

    /// Adopt a daemon launched by a host-specific process manager.
    ///
    /// The supervisor records the endpoint but does not take ownership of the
    /// process behind it. This is used by desktop shells that launch a
    /// packaged sidecar through their platform integration.
    pub fn attach_existing(&mut self, url: String) -> Result<DaemonEndpoint> {
        validate_websocket_url(&url)?;
        let endpoint = DaemonEndpoint {
            mode: if url.starts_with("wss://") {
                DaemonMode::RemoteWebSocket
            } else {
                DaemonMode::LocalExisting
            },
            websocket_url: url,
        };
        self.endpoint = Some(endpoint.clone());
        Ok(endpoint)
    }

    pub fn set_remote_enabled(&mut self, enabled: bool) -> Result<DaemonEndpoint> {
        if self.config.remote_enabled == enabled {
            return self.connect_or_launch();
        }
        if enabled
            && self
                .endpoint
                .as_ref()
                .is_some_and(|endpoint| endpoint.mode == DaemonMode::LocalExisting)
        {
            bail!("desktop remote access requires an app-owned daemon");
        }
        self.shutdown()?;
        self.config.remote_enabled = enabled;
        self.connect_or_launch()
    }

    pub fn connect_or_launch(&mut self) -> Result<DaemonEndpoint> {
        self.connect_or_launch_inner(None)
    }

    fn connect_or_launch_inner(
        &mut self,
        cancellation: Option<&DaemonStartupCancellation>,
    ) -> Result<DaemonEndpoint> {
        check_startup_cancellation(cancellation)?;
        {
            let mut owned_child = self.child.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(child) = owned_child.as_mut() {
                if child
                    .try_wait()
                    .context("could not inspect app-owned daemon")?
                    .is_some()
                {
                    *owned_child = None;
                    self.endpoint = None;
                }
            }
        }
        if let Some(endpoint) = &self.endpoint {
            return Ok(endpoint.clone());
        }

        if let Some(url) = &self.config.explicit_url {
            if self.config.remote_enabled {
                bail!(
                    "MEW_DESKTOP_DAEMON_URL is attach-only and cannot enable desktop remote mode"
                );
            }
            let endpoint = DaemonEndpoint {
                websocket_url: url.clone(),
                mode: if url.starts_with("wss://") {
                    DaemonMode::RemoteWebSocket
                } else {
                    DaemonMode::LocalExisting
                },
            };
            self.endpoint = Some(endpoint.clone());
            return Ok(endpoint);
        }

        let address = allocate_local_address(self.config.local_port)?;
        let url = websocket_url(address);
        // An ephemeral address cannot refer to a configured existing daemon.
        // Probing it can even connect the socket to itself after allocation.
        if self.config.local_port != 0 {
            if let Ok(stream) = TcpStream::connect_timeout(&address, PROBE_TIMEOUT) {
                probe_daemon_connection(&url, stream).with_context(|| {
                    format!(
                        "daemon address {address} is already in use; restart or update the daemon \
                 before connecting; no second daemon was launched"
                    )
                })?;
                let endpoint = DaemonEndpoint {
                    websocket_url: url,
                    mode: DaemonMode::LocalExisting,
                };
                self.endpoint = Some(endpoint.clone());
                return Ok(endpoint);
            }
        }

        let binary =
            self.config.daemon_binary.as_deref().ok_or_else(|| {
                anyhow::anyhow!("no daemon binary configured for app-owned launch")
            })?;
        spawn_daemon(
            address,
            binary,
            self.config.remote_enabled,
            self.config.log_dir.as_deref(),
            self.config.startup_timeout,
            &self.child,
            cancellation,
        )?;
        let endpoint = DaemonEndpoint {
            websocket_url: url,
            mode: DaemonMode::LocalOwned,
        };
        self.endpoint = Some(endpoint.clone());
        Ok(endpoint)
    }

    pub fn restart(&mut self) -> Result<DaemonEndpoint> {
        self.shutdown()?;
        self.connect_or_launch()
    }

    pub fn shutdown(&mut self) -> Result<()> {
        self.endpoint = None;
        shutdown_child(&self.child);
        Ok(())
    }
}

fn shutdown_child(owned_child: &Mutex<Option<Child>>) {
    let mut owned_child = owned_child
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(mut child) = owned_child.take() {
        #[cfg(unix)]
        {
            let _ = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                    Err(_) => break,
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn check_startup_cancellation(cancellation: Option<&DaemonStartupCancellation>) -> Result<()> {
    if cancellation.is_some_and(|cancellation| cancellation.cancelled.load(Ordering::Acquire)) {
        bail!("daemon startup cancelled");
    }
    Ok(())
}

impl Drop for DesktopSupervisor {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn allocate_local_address(port: u16) -> Result<SocketAddr> {
    if port != 0 {
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    Ok(listener.local_addr()?)
}

fn spawn_daemon(
    address: SocketAddr,
    binary: &Path,
    remote_enabled: bool,
    log_dir: Option<&Path>,
    startup_timeout: Duration,
    owned_child: &Mutex<Option<Child>>,
    cancellation: Option<&DaemonStartupCancellation>,
) -> Result<()> {
    let mut command = Command::new(binary);
    if let Some(env) = shell_env::resolve_daemon_env() {
        command.envs(env);
    }
    let port_arg = format!("127.0.0.1:{}", address.port());
    command.args(["daemon", "--port", &port_arg]);
    if remote_enabled {
        command.arg("--remote");
        command.env("MEW_REMOTE_MODE", "desktop");
    }
    command.stdin(Stdio::null());
    if let Some(log_dir) = log_dir {
        std::fs::create_dir_all(log_dir)?;
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("desktop-daemon.log"))?;
        command.stdout(Stdio::from(log.try_clone()?));
        command.stderr(Stdio::from(log));
    } else {
        command.stdout(Stdio::null()).stderr(Stdio::null());
    }
    mark_inherited_descriptors_close_on_exec(&mut command)?;
    {
        let mut owned_child = owned_child
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        check_startup_cancellation(cancellation)?;
        *owned_child = Some(
            command
                .spawn()
                .with_context(|| format!("spawn configured daemon {}", binary.display()))?,
        );
    }
    match wait_for_daemon(address, startup_timeout, owned_child, cancellation) {
        Ok(()) => Ok(()),
        Err(error) => {
            shutdown_child(owned_child);
            Err(error.context(format!(
                "configured daemon {} did not become compatible at {address}; restart or update the daemon",
                binary.display()
            )))
        }
    }
}

fn wait_for_daemon(
    address: SocketAddr,
    timeout: Duration,
    owned_child: &Mutex<Option<Child>>,
    cancellation: Option<&DaemonStartupCancellation>,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut last_error = None;
    while Instant::now() < deadline {
        check_startup_cancellation(cancellation)?;
        {
            let mut guard = owned_child
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(child) = guard.as_mut() {
                if let Some(status) = child
                    .try_wait()
                    .context("could not inspect app-owned daemon during startup")?
                {
                    *guard = None;
                    bail!("daemon exited during startup with {status}");
                }
            }
        }
        match probe_daemon(&websocket_url(address)) {
            Ok(()) => return check_startup_cancellation(cancellation),
            Err(error) => last_error = Some(error),
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("daemon startup timed out")))
}

fn probe_daemon(url: &str) -> Result<()> {
    validate_websocket_url(url)?;
    let address = websocket_address(url)?;
    let stream = TcpStream::connect_timeout(&address, PROBE_TIMEOUT)
        .with_context(|| format!("connect to daemon at {url}"))?;
    probe_daemon_connection(url, stream)
}

fn probe_daemon_connection(url: &str, stream: TcpStream) -> Result<()> {
    stream.set_read_timeout(Some(PROBE_TIMEOUT))?;
    stream.set_write_timeout(Some(PROBE_TIMEOUT))?;
    let mut request = tungstenite::client::IntoClientRequest::into_client_request(url)
        .context("build daemon health check request")?;
    if let Some(token) = mew_protocol::local_auth::loopback_port(url)
        .and_then(mew_protocol::local_auth::read_local_tcp_token)
    {
        let header = tungstenite::http::HeaderValue::from_str(&format!("Bearer {token}"))
            .context("invalid local daemon bearer token")?;
        request
            .headers_mut()
            .insert(tungstenite::http::header::AUTHORIZATION, header);
    }
    let (mut socket, _) = client(request, stream).context("complete daemon websocket handshake")?;
    socket
        .send(Message::Text(r#"{"type":"ping"}"#.into()))
        .context("send daemon health check")?;
    let response = socket.read().context("read daemon health check")?;
    let Message::Text(text) = response else {
        bail!("daemon health check returned a non-text response");
    };
    match mew_protocol::decode_json(text.as_ref()).context("invalid daemon protocol handshake")? {
        mew_protocol::ServerMessage::Pong {
            protocol_version,
            version,
            ..
        } => {
            if protocol_version != mew_protocol::PROTOCOL_VERSION {
                bail!(
                    "incompatible daemon protocol {protocol_version} (daemon {version}); \
                     this app requires {}; restart or update the daemon and app",
                    mew_protocol::PROTOCOL_VERSION
                );
            }
        }
        _ => bail!("daemon protocol health check returned an unexpected response"),
    }
    Ok(())
}

fn websocket_address(url: &str) -> Result<SocketAddr> {
    let authority = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("wss://"))
        .ok_or_else(|| anyhow::anyhow!("daemon URL must start with ws:// or wss://"))?
        .split('/')
        .next()
        .filter(|authority| !authority.is_empty())
        .ok_or_else(|| anyhow::anyhow!("daemon URL is missing a host"))?;
    authority
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow::anyhow!("daemon URL did not resolve to an address"))
}

fn websocket_url(address: SocketAddr) -> String {
    format!("ws://{address}")
}

fn validate_websocket_url(url: &str) -> Result<()> {
    if url.starts_with("ws://") || url.starts_with("wss://") {
        return Ok(());
    }
    bail!("daemon URL must start with ws:// or wss://")
}

fn parse_port(value: &str) -> Result<u16> {
    let port = value
        .parse::<u16>()
        .with_context(|| "MEW_DESKTOP_DAEMON_PORT must be a valid TCP port")?;
    if port == 0 {
        bail!("MEW_DESKTOP_DAEMON_PORT must be 1-65535 when explicitly set")
    }
    Ok(port)
}

/// Snapshot the process's open descriptors above stderr.
#[cfg(unix)]
pub fn inherited_descriptors() -> std::io::Result<Vec<std::os::fd::RawFd>> {
    #[cfg(target_os = "linux")]
    let path = "/proc/self/fd";
    #[cfg(not(target_os = "linux"))]
    let path = "/dev/fd";

    let mut descriptors = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(fd) = name
            .to_str()
            .and_then(|name| name.parse::<std::os::fd::RawFd>().ok())
            .filter(|&fd| fd > libc::STDERR_FILENO)
        {
            descriptors.push(fd);
        }
    }
    Ok(descriptors)
}

fn mark_inherited_descriptors_close_on_exec(command: &mut Command) -> Result<()> {
    #[cfg(unix)]
    {
        let descriptors = inherited_descriptors().context("list inherited daemon descriptors")?;
        // Snapshot before fork. The listing itself may appear in the snapshot
        // and its descriptor number may be reused for Rust's exec-error pipe.
        // Mark descriptors close-on-exec so that pipe survives a failed exec.
        unsafe {
            command.pre_exec(move || {
                for &fd in &descriptors {
                    if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1 {
                        let error = std::io::Error::last_os_error();
                        if error.raw_os_error() != Some(libc::EBADF) {
                            return Err(error);
                        }
                    }
                }
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    let _ = command;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_legacy_daemon_is_rejected_without_launching_a_second_process() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            assert_eq!(
                socket.read().unwrap().into_text().unwrap(),
                r#"{"type":"ping"}"#
            );
            socket
                .send(Message::Text(r#"{"type":"pong","version":"0.2.0"}"#.into()))
                .unwrap();
            finish_rx.recv().unwrap();
        });
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig {
            local_port: address.port(),
            daemon_binary: Some(PathBuf::from("/missing/daemon")),
            ..SupervisorConfig::default()
        });

        let result = supervisor.connect_or_launch();
        finish_tx.send(()).unwrap();
        server.join().unwrap();

        let error = result.expect_err("legacy daemon must be rejected");
        assert!(format!("{error:#}").contains("protocol"));
        assert!(format!("{error:#}").contains("restart"));
        assert!(supervisor.endpoint().is_none());
        assert!(supervisor.child.lock().unwrap().is_none());
    }

    #[test]
    fn daemon_probe_requires_a_well_formed_current_revision() {
        for (response, compatible) in [
            (
                format!(
                    r#"{{"type":"pong","version":"test","protocol_version":{}}}"#,
                    mew_protocol::PROTOCOL_VERSION
                ),
                true,
            ),
            (
                format!(
                    r#"{{"type":"pong","version":"future","protocol_version":{}}}"#,
                    mew_protocol::PROTOCOL_VERSION + 1
                ),
                false,
            ),
            (
                r#"{"type":"pong","version":"broken","protocol_version":"1"}"#.to_string(),
                false,
            ),
            (r#"{"type":"pong"}"#.to_string(), false),
        ] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let mut socket = tungstenite::accept(stream).unwrap();
                assert_eq!(
                    socket.read().unwrap().into_text().unwrap(),
                    r#"{"type":"ping"}"#
                );
                socket.send(Message::Text(response)).unwrap();
            });

            let result = probe_daemon(&websocket_url(address));

            assert_eq!(result.is_ok(), compatible);
            if let Err(error) = result {
                assert!(format!("{error:#}").contains("protocol"));
            }
            server.join().unwrap();
        }
    }

    #[test]
    fn explicit_websocket_endpoint_is_attach_only() {
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig {
            explicit_url: Some("ws://127.0.0.1:43210/ws".into()),
            ..SupervisorConfig::default()
        });
        let endpoint = supervisor.connect_or_launch().unwrap();
        assert_eq!(endpoint.websocket_url, "ws://127.0.0.1:43210/ws");
        assert_eq!(endpoint.mode, DaemonMode::LocalExisting);
        supervisor.shutdown().unwrap();
    }

    #[test]
    fn host_launched_endpoint_can_be_adopted_without_process_ownership() {
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig::default());

        let endpoint = supervisor
            .attach_existing("ws://127.0.0.1:43210".into())
            .unwrap();

        assert_eq!(endpoint.mode, DaemonMode::LocalExisting);
        assert_eq!(supervisor.endpoint(), Some(&endpoint));
    }

    #[test]
    fn explicit_remote_endpoint_cannot_enable_local_remote_mode() {
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig {
            explicit_url: Some("ws://127.0.0.1:43210".into()),
            remote_enabled: true,
            ..SupervisorConfig::default()
        });
        assert!(supervisor.connect_or_launch().is_err());
    }

    #[test]
    fn zero_port_allocates_loopback_port() {
        let address = allocate_local_address(0).unwrap();
        assert_eq!(address.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_ne!(address.port(), 0);
    }

    #[test]
    fn invalid_ports_and_urls_are_rejected() {
        assert!(parse_port("0").is_err());
        assert!(parse_port("65536").is_err());
        assert!(validate_websocket_url("http://127.0.0.1:1").is_err());
        assert!(websocket_address("ws://").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn reconnect_preserves_a_live_owned_process() {
        let child = Command::new("sh")
            .args(["-c", "exec sleep 30"])
            .spawn()
            .unwrap();
        let child_pid = child.id();
        let endpoint = DaemonEndpoint {
            websocket_url: "ws://127.0.0.1:43210".into(),
            mode: DaemonMode::LocalOwned,
        };
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig::default());
        *supervisor.child.lock().unwrap() = Some(child);
        supervisor.endpoint = Some(endpoint.clone());

        assert_eq!(supervisor.connect_or_launch().unwrap(), endpoint);
        assert_eq!(
            supervisor.child.lock().unwrap().as_ref().unwrap().id(),
            child_pid
        );
        assert!(supervisor
            .child
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .try_wait()
            .unwrap()
            .is_none());
    }

    #[cfg(unix)]
    #[test]
    fn reconnect_reaps_an_exited_process_and_probes_the_rendezvous() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            assert_eq!(
                socket.read().unwrap().into_text().unwrap(),
                r#"{"type":"ping"}"#
            );
            socket
                .send(Message::Text(format!(
                    r#"{{"type":"pong","version":"test","protocol_version":{}}}"#,
                    mew_protocol::PROTOCOL_VERSION
                )))
                .unwrap();
        });
        let mut child = Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap();
        child.wait().unwrap();
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig {
            local_port: address.port(),
            ..SupervisorConfig::default()
        });
        *supervisor.child.lock().unwrap() = Some(child);
        supervisor.endpoint = Some(DaemonEndpoint {
            websocket_url: websocket_url(address),
            mode: DaemonMode::LocalOwned,
        });

        let endpoint = supervisor.connect_or_launch().unwrap();

        assert_eq!(endpoint.mode, DaemonMode::LocalExisting);
        assert_eq!(endpoint.websocket_url, websocket_url(address));
        assert!(supervisor.child.lock().unwrap().is_none());
        server.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn failed_reconnect_does_not_keep_an_exited_process_endpoint() {
        let address = allocate_local_address(0).unwrap();
        let mut child = Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap();
        child.wait().unwrap();
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig {
            local_port: address.port(),
            ..SupervisorConfig::default()
        });
        *supervisor.child.lock().unwrap() = Some(child);
        supervisor.endpoint = Some(DaemonEndpoint {
            websocket_url: websocket_url(address),
            mode: DaemonMode::LocalOwned,
        });

        assert!(supervisor.connect_or_launch().is_err());
        assert!(supervisor.endpoint().is_none());
        assert!(supervisor.child.lock().unwrap().is_none());

        let listener = TcpListener::bind(address).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            assert_eq!(
                socket.read().unwrap().into_text().unwrap(),
                r#"{"type":"ping"}"#
            );
            socket
                .send(Message::Text(format!(
                    r#"{{"type":"pong","version":"test","protocol_version":{}}}"#,
                    mew_protocol::PROTOCOL_VERSION
                )))
                .unwrap();
        });

        let endpoint = supervisor.connect_or_launch().unwrap();
        assert_eq!(endpoint.mode, DaemonMode::LocalExisting);
        assert_eq!(endpoint.websocket_url, websocket_url(address));
        server.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_gives_an_owned_daemon_time_to_clean_up() {
        let directory = tempfile::tempdir().unwrap();
        let ready = directory.path().join("ready");
        let stopped = directory.path().join("stopped");
        let child = Command::new("sh")
            .args(["-c", "trap 'printf stopped > \"$1\"; exit 0' TERM; touch \"$2\"; while :; do sleep 0.05; done", "sh"])
            .arg(&stopped).arg(&ready)
            .spawn().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !ready.exists() {
            assert!(std::time::Instant::now() < deadline, "child did not start");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig::default());
        *supervisor.child.lock().unwrap() = Some(child);
        supervisor.shutdown().unwrap();
        assert_eq!(std::fs::read_to_string(stopped).unwrap(), "stopped");
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_escalates_when_an_owned_daemon_ignores_sigterm() {
        let directory = tempfile::tempdir().unwrap();
        let ready = directory.path().join("ready");
        let child = Command::new("sh")
            .args([
                "-c",
                "trap '' TERM; touch \"$1\"; while :; do sleep 0.05; done",
                "sh",
            ])
            .arg(&ready)
            .spawn()
            .unwrap();
        let child_pid = child.id();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !ready.exists() {
            assert!(std::time::Instant::now() < deadline, "child did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig::default());
        *supervisor.child.lock().unwrap() = Some(child);
        supervisor.shutdown().unwrap();
        assert_ne!(unsafe { libc::kill(child_pid as libc::pid_t, 0) }, 0);
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_reaps_an_owned_child() {
        let child = Command::new("sh")
            .args(["-c", "exec sleep 30"])
            .spawn()
            .unwrap();
        let child_pid = child.id();
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig::default());
        *supervisor.child.lock().unwrap() = Some(child);

        supervisor.shutdown().unwrap();

        assert!(supervisor.child.lock().unwrap().is_none());
        assert_ne!(unsafe { libc::kill(child_pid as libc::pid_t, 0) }, 0);
    }

    #[cfg(unix)]
    #[test]
    fn cancelling_startup_reaps_the_child_before_the_probe_finishes() {
        use std::os::unix::fs::PermissionsExt;

        let directory = std::env::temp_dir().join(format!(
            "mew-supervisor-cancel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&directory).unwrap();
        let binary = directory.join("daemon");
        let pid_file = directory.join("pid");
        std::fs::write(
            &binary,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig {
            daemon_binary: Some(binary),
            startup_timeout: Duration::from_secs(1),
            ..SupervisorConfig::default()
        });
        let cancellation = supervisor.startup_cancellation();
        let worker_cancellation = cancellation.clone();
        let worker = std::thread::spawn(move || {
            supervisor.connect_or_launch_with_cancellation(&worker_cancellation)
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let child_pid = loop {
            if let Ok(pid) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = pid.trim().parse::<libc::pid_t>() {
                    break pid;
                }
            }
            if Instant::now() >= deadline {
                let result = worker.join().unwrap();
                panic!("daemon subprocess should start: {result:?}");
            }
            std::thread::sleep(Duration::from_millis(1));
        };

        cancellation.cancel();
        let child_was_reaped = unsafe { libc::kill(child_pid, 0) } != 0;
        let result = worker.join().unwrap();
        std::fs::remove_dir_all(directory).unwrap();

        assert!(
            child_was_reaped,
            "cancellation should synchronously reap the startup child"
        );
        assert!(format!("{:#}", result.unwrap_err()).contains("cancelled"));
    }

    #[cfg(unix)]
    #[test]
    fn cancelling_a_completed_startup_still_reaps_its_owned_child() {
        let child = Command::new("sh")
            .args(["-c", "exec sleep 30"])
            .spawn()
            .unwrap();
        let child_pid = child.id();
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig::default());
        *supervisor.child.lock().unwrap() = Some(child);
        supervisor.endpoint = Some(DaemonEndpoint {
            websocket_url: "ws://127.0.0.1:43210".into(),
            mode: DaemonMode::LocalOwned,
        });
        let cancellation = supervisor.startup_cancellation();
        supervisor
            .connect_or_launch_with_cancellation(&cancellation)
            .unwrap();

        cancellation.cancel();

        assert!(supervisor.child.lock().unwrap().is_none());
        assert_ne!(unsafe { libc::kill(child_pid as libc::pid_t, 0) }, 0);
    }

    #[cfg(unix)]
    #[test]
    fn cancelling_an_attach_only_connection_leaves_the_external_process_running() {
        let mut child = Command::new("sh")
            .args(["-c", "exec sleep 30"])
            .spawn()
            .unwrap();
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig {
            explicit_url: Some("ws://127.0.0.1:43210".into()),
            ..SupervisorConfig::default()
        });
        let cancellation = supervisor.startup_cancellation();
        let endpoint = supervisor
            .connect_or_launch_with_cancellation(&cancellation)
            .unwrap();

        cancellation.cancel();
        let external_process_running = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();

        assert_eq!(endpoint.mode, DaemonMode::LocalExisting);
        assert!(external_process_running);
    }

    #[cfg(unix)]
    #[test]
    fn exits_fast_when_daemon_crashes_during_startup() {
        let false_bin = if std::path::Path::new("/usr/bin/false").exists() {
            PathBuf::from("/usr/bin/false")
        } else {
            PathBuf::from("/bin/false")
        };
        let mut supervisor = DesktopSupervisor::new(SupervisorConfig {
            daemon_binary: Some(false_bin),
            startup_timeout: Duration::from_secs(10),
            ..SupervisorConfig::default()
        });
        let started = Instant::now();
        let err = supervisor
            .connect_or_launch()
            .expect_err("exiting binary must fail startup");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "expected fast crash detection, took {:?}",
            started.elapsed()
        );
        assert!(
            format!("{err:#}").contains("exited during startup"),
            "unexpected error: {err:#}"
        );
    }
}
