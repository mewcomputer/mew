//! mew-mobile-core: the Rust core for mobile clients (iOS/Android).
//!
//! Owns the iroh endpoint, manages per-daemon connections, decodes the
//! mew wire protocol, assembles session state, and emits typed events to
//! the platform layer via `CoreListener`.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use futures::{SinkExt, StreamExt};
use iroh::{Endpoint, SecretKey};
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use mew_message::{Part, ProviderEventWire};
use mew_protocol::{ClientMessage, ServerMessage};

pub mod activity;
pub mod codec;
pub mod events;
pub mod registry;
pub mod state;

pub use codec::decode_server_message_lenient;
pub use events::{CoreEvent, CoreListener, DaemonStatus, Decision, MobileQueuedMessage, TodoItem};
pub use registry::{DaemonEntry, DaemonId, DaemonRegistry};
pub use state::{AutomationSettings, DaemonSnapshot, SessionState};

/// The ALPN used by the mew daemon's iroh listener.
pub const MEW_ALPN: &[u8] = mew_client_core::MEW_ALPN;

uniffi::setup_scaffolding!();

/// Error type for the mobile core.
#[derive(Debug, uniffi::Error)]
pub enum CoreError {
    InvalidSecretKey,
    EndpointBindFailed { reason: String },
    RegistryLoadFailed { reason: String },
    RegistryUpdateFailed { reason: String },
    InvalidNodeId { reason: String },
    ParseFailed { reason: String },
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CoreError::InvalidSecretKey => write!(f, "invalid secret key (must be 32 bytes)"),
            CoreError::EndpointBindFailed { reason } => {
                write!(f, "failed to bind iroh endpoint: {reason}")
            }
            CoreError::RegistryLoadFailed { reason } => {
                write!(f, "failed to load daemon registry: {reason}")
            }
            CoreError::RegistryUpdateFailed { reason } => {
                write!(f, "failed to update saved daemon: {reason}")
            }
            CoreError::InvalidNodeId { reason } => write!(f, "invalid NodeId: {reason}"),
            CoreError::ParseFailed { reason } => write!(f, "parse failed: {reason}"),
        }
    }
}

impl std::error::Error for CoreError {}

/// Parse a pairing payload into a dialable NodeId string.
///
/// Accepts:
/// - Raw NodeId (e.g. the string from `endpoint.id().to_string()`)
/// - `mew001:<node_id>` — versioned payload per the accounts plan
///
/// Rejects unknown version prefixes loudly. Returns the NodeId string
/// on success, or an error with a clear message.
///
/// Result of parsing a pairing payload.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DialInfo {
    pub node_id: String,
    pub name: Option<String>,
    pub pairing_token: Option<String>,
}

/// Per spec notes #2 and #11: keep dial-info parsing behind this one
/// function since it's the most likely thing to change post-stage-1.
#[uniffi::export]
pub fn parse_dial_info(payload: String) -> Result<DialInfo, CoreError> {
    mew_client_core::parse_dial_info(&payload)
        .map(|info| DialInfo {
            node_id: info.node_id,
            name: info.name,
            pairing_token: info.pairing_token,
        })
        .map_err(|e| CoreError::ParseFailed {
            reason: e.to_string(),
        })
}

/// One instance per app launch. Owns the iroh endpoint and manages
/// connections to multiple daemons.
#[derive(uniffi::Object)]
pub struct MobileCore {
    endpoint: Endpoint,
    /// Shared with connection tasks so a consumed invite credential can be
    /// dropped as soon as the daemon accepts it.
    registry: Arc<Mutex<DaemonRegistry>>,
    connections: Mutex<HashMap<String, DaemonConnection>>,
    listener: Mutex<Option<Arc<dyn CoreListener>>>,
    /// Handle to the tokio runtime, captured during `new()`.
    /// Used by sync methods (connect, etc.) to spawn background tasks.
    runtime: tokio::runtime::Handle,
}

struct SentSessionRequest {
    operation: mew_protocol::SessionOperation,
    session_id: Option<String>,
    generation: u64,
}

/// Shared connection state, accessible from both the background task
/// (for updates) and the foreground API (for snapshots).
struct ConnState {
    /// Session requested by the user, retained across reconnects.
    requested_session: Mutex<Option<String>>,
    session_requests: Mutex<VecDeque<SentSessionRequest>>,
    legacy_session_error: Mutex<Option<String>>,
    /// Reject commands queued before a reconnect or attachment change.
    attachment_generation: AtomicU64,
    /// Settings belong to one connection, independently of session attachments.
    connection_generation: AtomicU64,
    /// SessionReady confirms this generation, even when reattaching the same ID.
    confirmed_generation: AtomicU64,
    /// Accepted prompts awaiting daemon running activity or rejection.
    pending_submissions: Mutex<HashMap<String, u64>>,
    history_pending: AtomicBool,
    /// Framework-independent daemon/session state used by desktop and mobile
    /// adapters. The UniFFI projection remains alongside it during migration.
    client_state: Mutex<mew_client_core::ClientState>,
    /// Per-session state assembler, updated by the message loop.
    session_state: Mutex<Option<SessionState>>,
    /// Daemon version from last Pong.
    daemon_version: Mutex<Option<String>>,
    /// Available models from last ListModels.
    models: Mutex<Vec<state::ModelInfo>>,
    /// Session title (from SessionTitleChanged).
    session_title: Mutex<Option<String>>,
    /// Event listener, read per-event so set_listener() after connect works.
    listener: Mutex<Option<Arc<dyn CoreListener>>>,
    /// Current permission mode (lowercase id, e.g. "standard", "dangerous").
    permission_mode: Mutex<Option<String>>,
    /// Current model name.
    current_model: Mutex<Option<String>>,
    /// Current provider name.
    current_provider: Mutex<Option<String>>,
    /// Current thinking variant (None = thinking disabled).
    thinking_variant: Mutex<Option<String>>,
    /// Current persona name (None = default/no persona).
    current_persona: Mutex<Option<String>>,
    /// Available personas from last PersonaList.
    available_personas: Mutex<Vec<crate::events::PersonaInfo>>,
    automation_settings: Mutex<Option<AutomationSettings>>,
    #[cfg(test)]
    shared_events: Mutex<Vec<mew_client_core::ClientEvent>>,
}

impl ConnState {
    fn new() -> Self {
        Self {
            requested_session: Mutex::new(None),
            session_requests: Mutex::new(VecDeque::new()),
            legacy_session_error: Mutex::new(None),
            attachment_generation: AtomicU64::new(0),
            connection_generation: AtomicU64::new(0),
            confirmed_generation: AtomicU64::new(u64::MAX),
            pending_submissions: Mutex::new(HashMap::new()),
            history_pending: AtomicBool::new(false),
            client_state: Mutex::new(mew_client_core::ClientState::default()),
            session_state: Mutex::new(None),
            daemon_version: Mutex::new(None),
            models: Mutex::new(Vec::new()),
            session_title: Mutex::new(None),
            listener: Mutex::new(None),
            permission_mode: Mutex::new(None),
            current_model: Mutex::new(None),
            current_provider: Mutex::new(None),
            thinking_variant: Mutex::new(None),
            current_persona: Mutex::new(None),
            available_personas: Mutex::new(Vec::new()),
            automation_settings: Mutex::new(None),
            #[cfg(test)]
            shared_events: Mutex::new(Vec::new()),
        }
    }

    fn record_session_request(&self, message: &ClientMessage, generation: u64) {
        let (operation, session_id) = match message {
            ClientMessage::NewSession { .. } => (mew_protocol::SessionOperation::Create, None),
            ClientMessage::AttachSession { session_id, .. } => (
                mew_protocol::SessionOperation::Attach,
                Some(session_id.clone()),
            ),
            _ => return,
        };
        self.session_requests
            .lock()
            .unwrap()
            .push_back(SentSessionRequest {
                operation,
                session_id,
                generation,
            });
    }

    fn invalidate_session_commands(&self) {
        self.attachment_generation.fetch_add(1, Ordering::Relaxed);
        self.pending_submissions.lock().unwrap().clear();
        self.history_pending.store(false, Ordering::Relaxed);
    }

    fn release_submission(&self, session_id: &str, generation: u64) {
        let mut pending = self.pending_submissions.lock().unwrap();
        if pending.get(session_id) == Some(&generation) {
            pending.remove(session_id);
        }
    }

    fn push_shared_events(&self, events: impl IntoIterator<Item = mew_client_core::ClientEvent>) {
        #[cfg(test)]
        self.shared_events.lock().unwrap().extend(events);
        #[cfg(not(test))]
        drop(events);
    }

    fn push_shared_event(&self, event: mew_client_core::ClientEvent) {
        #[cfg(test)]
        self.shared_events.lock().unwrap().push(event);
        #[cfg(not(test))]
        drop(event);
    }

    #[cfg(test)]
    fn take_shared_events(&self) -> Vec<mew_client_core::ClientEvent> {
        std::mem::take(&mut *self.shared_events.lock().unwrap())
    }
}

/// Per-daemon connection state. Stored in the connections map keyed by
/// the daemon's node_id string.
struct DaemonConnection {
    /// Channel for sending ClientMessages to the background task, which
    /// forwards them over the WebSocket.
    tx: mpsc::UnboundedSender<QueuedCommand>,
    /// Shared state between the background task and the foreground API.
    state: Arc<ConnState>,
    retry: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

struct QueuedCommand {
    message: ClientMessage,
    session_id: Option<String>,
    generation: Option<u64>,
    connection_generation: Option<u64>,
}

impl QueuedCommand {
    fn delivery_failure(&self, daemon: &str, title: &str, detail: &str) -> Option<CoreEvent> {
        match &self.message {
            ClientMessage::ReadDaemonSettings { request_id }
            | ClientMessage::SaveSessionDefaults { request_id, .. }
            | ClientMessage::ResetSessionDefaults { request_id }
            | ClientMessage::RevokeDevice { request_id, .. } => {
                Some(CoreEvent::DaemonManagementFailed {
                    daemon: daemon.into(),
                    request_id: request_id.clone(),
                    message: detail.into(),
                })
            }
            _ => self.session_id.as_ref().map(|session_id| CoreEvent::Alert {
                daemon: daemon.into(),
                session_id: session_id.clone(),
                kind: "error".into(),
                title: title.into(),
                detail: Some(detail.into()),
            }),
        }
    }

    fn ready(&self, state: &ConnState) -> bool {
        if let Some(generation) = self.connection_generation {
            let client = state.client_state.lock().unwrap();
            let valid = client.connection == Some(mew_client_core::ConnectionStatus::Connected)
                && state.connection_generation.load(Ordering::Relaxed) == generation
                && (!matches!(self.message, ClientMessage::NewSession { .. })
                    || self.generation
                        == Some(state.attachment_generation.load(Ordering::Relaxed)));
            if !valid {
                return false;
            }
        }
        if let Some(session_id) = &self.session_id {
            let client = state.client_state.lock().unwrap();
            let generation = state.attachment_generation.load(Ordering::Relaxed);
            if self.generation != Some(generation)
                || state.confirmed_generation.load(Ordering::Relaxed) != generation
            {
                return false;
            }
            return client.connection == Some(mew_client_core::ConnectionStatus::Connected)
                && client.attached_session.as_ref() == Some(session_id)
                && state.requested_session.lock().unwrap().as_ref() == Some(session_id);
        }
        if let ClientMessage::AttachSession { session_id, .. } = &self.message {
            return state.requested_session.lock().unwrap().as_ref() == Some(session_id)
                && self.generation == Some(state.attachment_generation.load(Ordering::Relaxed));
        }
        true
    }
}

impl DaemonConnection {
    fn send(&self, message: ClientMessage) -> bool {
        let connection_generation = if matches!(
            &message,
            ClientMessage::ReadAutomationSettings
                | ClientMessage::SetAutoTitle { .. }
                | ClientMessage::SetAutoSummary { .. }
                | ClientMessage::ReadDaemonSettings { .. }
                | ClientMessage::ResetSessionDefaults { .. }
                | ClientMessage::RevokeDevice { .. }
                | ClientMessage::SaveSessionDefaults { .. }
                | ClientMessage::NewSession { .. }
        ) {
            let client = self.state.client_state.lock().unwrap();
            if client.connection != Some(mew_client_core::ConnectionStatus::Connected) {
                return false;
            }
            Some(self.state.connection_generation.load(Ordering::Relaxed))
        } else {
            None
        };
        let session_scoped = matches!(
            &message,
            ClientMessage::Cancel
                | ClientMessage::PermissionResponse { .. }
                | ClientMessage::AskUserResponse { .. }
                | ClientMessage::GoalResponse { .. }
                | ClientMessage::SwitchModel { .. }
                | ClientMessage::SetPermissionMode { .. }
                | ClientMessage::SlashCommand { .. }
                | ClientMessage::SetThinkingVariant { .. }
                | ClientMessage::ListPersonas
                | ClientMessage::ListMentionCandidates
                | ClientMessage::SwitchPersona { .. }
                | ClientMessage::ReadFilePreview { .. }
                | ClientMessage::ReadFileBytes { .. }
                | ClientMessage::ReadSessionDiff { .. }
                | ClientMessage::LoadSessionHistory { .. }
                | ClientMessage::ReadSubagentHistory { .. }
                | ClientMessage::ReadJobOutput { .. }
                | ClientMessage::SaveSessionDefaults { .. }
                | ClientMessage::EnqueueMessage { .. }
                | ClientMessage::UpdateQueuedMessage { .. }
                | ClientMessage::RemoveQueuedMessage { .. }
        );
        let (session_id, generation) = if session_scoped {
            let client = self.state.client_state.lock().unwrap();
            let session_id = client.attached_session.clone();
            let generation = self.state.attachment_generation.load(Ordering::Relaxed);
            if self.state.confirmed_generation.load(Ordering::Relaxed) != generation
                || client.connection != Some(mew_client_core::ConnectionStatus::Connected)
                || session_id.is_none()
                || session_id != *self.state.requested_session.lock().unwrap()
                || matches!(&message, ClientMessage::ReadSessionDiff { session_id: requested, .. }
                    | ClientMessage::ReadFilePreview { session_id: requested, .. }
                    | ClientMessage::ReadFileBytes { session_id: requested, .. }
                    | ClientMessage::LoadSessionHistory { session_id: requested, .. }
                    | ClientMessage::ReadSubagentHistory { session_id: requested, .. }
                    | ClientMessage::ReadJobOutput { session_id: requested, .. }
                    | ClientMessage::SaveSessionDefaults { session_id: requested, .. }
                    | ClientMessage::EnqueueMessage { session_id: requested, .. }
                    | ClientMessage::UpdateQueuedMessage { session_id: requested, .. }
                    | ClientMessage::RemoveQueuedMessage { session_id: requested, .. }
                    if session_id.as_ref() != Some(requested))
            {
                return false;
            }
            (session_id, Some(generation))
        } else if matches!(
            &message,
            ClientMessage::NewSession { .. } | ClientMessage::AttachSession { .. }
        ) {
            (
                None,
                Some(self.state.attachment_generation.load(Ordering::Relaxed)),
            )
        } else {
            (None, None)
        };
        self.tx
            .send(QueuedCommand {
                message,
                session_id,
                generation,
                connection_generation,
            })
            .is_ok()
    }
}

impl Drop for DaemonConnection {
    fn drop(&mut self) {
        *self.state.listener.lock().unwrap() = None;
        self.task.abort();
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl MobileCore {
    /// Create a new core with the given persistent secret key (32 bytes).
    /// The key should be loaded from the platform keychain by the Swift layer.
    /// This is async because it binds the iroh endpoint.
    #[uniffi::constructor]
    pub async fn new(secret_key_bytes: Vec<u8>, data_dir: String) -> Result<Self, CoreError> {
        let secret_key_bytes: [u8; 32] = secret_key_bytes
            .as_slice()
            .try_into()
            .map_err(|_| CoreError::InvalidSecretKey)?;
        let secret_key = SecretKey::from_bytes(&secret_key_bytes);
        let registry_path = PathBuf::from(data_dir).join("daemons.json");
        let registry =
            DaemonRegistry::load(registry_path).map_err(|e| CoreError::RegistryLoadFailed {
                reason: e.to_string(),
            })?;

        let endpoint = Endpoint::builder(iroh::endpoint::presets::N0)
            .secret_key(secret_key)
            .bind()
            .await
            .map_err(|e| CoreError::EndpointBindFailed {
                reason: e.to_string(),
            })?;

        // Capture the tokio runtime handle so sync methods can spawn tasks.
        let runtime = tokio::runtime::Handle::current();

        Ok(Self {
            endpoint,
            registry: Arc::new(Mutex::new(registry)),
            connections: Mutex::new(HashMap::new()),
            listener: Mutex::new(None),
            runtime,
        })
    }

    /// This phone's NodeId (public key).
    pub fn node_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    /// Add a daemon to the registry.
    pub fn add_daemon(&self, node_id: String, name: String) -> DaemonId {
        self.registry.lock().unwrap().add(node_id, name)
    }

    /// Add a daemon from an invite payload and retain its pairing credential
    /// for reconnects.
    pub fn add_daemon_with_token(&self, node_id: String, name: String, token: String) -> DaemonId {
        self.registry
            .lock()
            .unwrap()
            .add_with_token(node_id, name, token)
    }

    /// Remove a daemon from the registry and disconnect.
    pub fn remove_daemon(&self, id: DaemonId) {
        self.registry.lock().unwrap().remove(&id);
        self.disconnect(id);
    }

    /// List all known daemons.
    pub fn list_daemons(&self) -> Vec<DaemonEntry> {
        self.registry.lock().unwrap().list()
    }

    /// Persist a local nickname without contacting or reconnecting the daemon.
    pub fn rename_daemon(&self, id: DaemonId, name: String) -> Result<(), CoreError> {
        self.registry
            .lock()
            .unwrap()
            .rename(&id, name)
            .map_err(|error| CoreError::RegistryUpdateFailed {
                reason: format!("{error:#}"),
            })
    }

    /// Retry a saved daemon immediately while retaining its requested session.
    pub fn retry_connection(&self, id: DaemonId) -> bool {
        if self.registry.lock().unwrap().get(&id).is_none() {
            return false;
        }
        {
            let connections = self.connections.lock().unwrap();
            if let Some(connection) = connections.get(&id.node_id) {
                if matches!(
                    connection.state.client_state.lock().unwrap().connection,
                    Some(mew_client_core::ConnectionStatus::Backoff { .. })
                ) {
                    connection.retry.notify_one();
                }
                return true;
            }
        }
        self.connect(id);
        true
    }

    /// Connect to a daemon. Connection progress is reported via events.
    pub fn connect(&self, id: DaemonId) {
        let entry = match self.registry.lock().unwrap().get(&id) {
            Some(e) => e.clone(),
            None => return,
        };

        let mut conns = self.connections.lock().unwrap();
        if conns.contains_key(&id.node_id) {
            return;
        }
        let (tx, rx) = mpsc::unbounded_channel::<QueuedCommand>();
        let conn_state = Arc::new(ConnState::new());
        let retry = Arc::new(Notify::new());

        let endpoint = self.endpoint.clone();
        let daemon_id = id.node_id.clone();
        let node_id = entry.node_id.clone();
        let registry = self.registry.clone();
        // Cleared in place once the daemon accepts the handshake, so the
        // reconnect loop stops replaying a credential that no longer exists.
        let mut pairing_token = entry.pairing_token.clone();

        // Sync the listener into ConnState so the background task reads
        // it per-event (supports set_listener after connect).
        {
            let l = self.listener.lock().unwrap().clone();
            *conn_state.listener.lock().unwrap() = l;
        }

        // Spawn the background connection task.
        let conn_state_for_task = conn_state.clone();
        let retry_for_task = retry.clone();
        let task = self.runtime.spawn(async move {
            // Reconnect loop with exponential backoff (spec: 1s, 2s, 4s… cap 30s).
            let mut attempt: u32 = 0;
            let mut rx = rx;
            loop {
                let result = connect_and_run(
                    &endpoint,
                    &daemon_id,
                    &node_id,
                    &mut pairing_token,
                    &registry,
                    &mut rx,
                    &conn_state_for_task,
                )
                .await;

                // Resolve the outcome into either "stop" or a reason to surface.
                let error = match result {
                    Err(e) => {
                        let msg = e.to_string();
                        warn!(daemon = %daemon_id, error = %msg, attempt, "connection failed");
                        msg
                    }
                    Ok(ConnOutcome::UserDisconnected) => break,
                    Ok(ConnOutcome::Dropped { reason }) => reason,
                };

                // Exponential backoff with jitter.
                let base_secs = 1u64 << attempt.min(5); // 1, 2, 4, 8, 16, 32
                let capped = base_secs.min(30);
                let jitter = rand_jitter() % 500; // 0-499ms jitter
                let delay = Duration::from_millis(capped * 1000 + jitter);

                set_shared_connection_status(&conn_state_for_task, mew_client_core::ConnectionStatus::Backoff { attempt, error: error.clone() });

                if let Some(ref l) = *conn_state_for_task.listener.lock().unwrap() {
                    l.on_event(CoreEvent::DaemonStatusChanged {
                        daemon: daemon_id.clone(),
                        status: DaemonStatus::Backoff {
                            attempt,
                            error: error.clone(),
                        },
                    });
                }

                info!(daemon = %daemon_id, attempt, delay_ms = delay.as_millis(), "reconnecting after backoff");
                tokio::select! {
                    _ = tokio::time::sleep(delay) => attempt += 1,
                    _ = retry_for_task.notified() => attempt = 0,
                }
            }

            conn_state_for_task.push_shared_event(
                conn_state_for_task
                    .client_state
                    .lock()
                    .unwrap()
                    .set_connection_status(mew_client_core::ConnectionStatus::Disconnected),
            );
            if let Some(ref l) = *conn_state_for_task.listener.lock().unwrap() {
                l.on_event(CoreEvent::DaemonStatusChanged {
                    daemon: daemon_id.clone(),
                    status: DaemonStatus::Disconnected,
                });
            }
        });
        conns.insert(
            id.node_id,
            DaemonConnection {
                tx,
                state: conn_state,
                retry,
                task,
            },
        );
    }

    /// Disconnect from a daemon.
    pub fn disconnect(&self, id: DaemonId) {
        let removed = self.connections.lock().unwrap().remove(&id.node_id);
        if let Some(conn) = removed {
            set_shared_connection_status(
                &conn.state,
                mew_client_core::ConnectionStatus::Disconnected,
            );
            drop(conn);
            if let Some(listener) = self.listener.lock().unwrap().clone() {
                listener.on_event(CoreEvent::DaemonStatusChanged {
                    daemon: id.node_id,
                    status: DaemonStatus::Disconnected,
                });
            }
        }
    }

    /// Attach to a session on a daemon.
    pub fn attach(&self, id: DaemonId, session_id: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            if conn.state.client_state.lock().unwrap().connection
                == Some(mew_client_core::ConnectionStatus::Connected)
                && conn.state.requested_session.lock().unwrap().as_ref() == Some(&session_id)
            {
                return;
            }
            conn.state.invalidate_session_commands();
            *conn.state.requested_session.lock().unwrap() = Some(session_id.clone());
            let _ = conn.send(ClientMessage::AttachSession {
                session_id: session_id.clone(),
                client_kind: mew_protocol::ClientKind::Mobile,
            });
        }
    }

    /// Queue a prompt only after the requested session is confirmed.
    /// False leaves the caller's composer and transcript unchanged.
    pub fn prompt(&self, id: DaemonId, text: String) -> bool {
        self.send_prompt_with_attachments(id, text, Vec::new())
    }

    /// Queue a prompt with optional file/image attachments only after the requested
    /// session is confirmed. False leaves the caller's composer and transcript unchanged.
    pub fn send_prompt_with_attachments(
        &self,
        id: DaemonId,
        text: String,
        attachments: Vec<events::PromptAttachment>,
    ) -> bool {
        let conns = self.connections.lock().unwrap();
        let Some(conn) = conns.get(&id.node_id) else {
            return false;
        };
        let mut client = conn.state.client_state.lock().unwrap();
        let Some(session_id) = client.attached_session.clone() else {
            return false;
        };
        let generation = conn.state.attachment_generation.load(Ordering::Relaxed);
        if conn.state.confirmed_generation.load(Ordering::Relaxed) != generation
            || client.connection != Some(mew_client_core::ConnectionStatus::Connected)
            || client
                .session(&session_id)
                .is_some_and(|session| session.running)
            || conn.state.requested_session.lock().unwrap().as_deref() != Some(&session_id)
        {
            return false;
        }
        let mut pending = conn.state.pending_submissions.lock().unwrap();
        if pending.contains_key(&session_id) {
            return false;
        }
        let proto_attachments: Vec<mew_protocol::Attachment> = attachments
            .into_iter()
            .map(|a| mew_protocol::Attachment {
                path: a.path,
                mime: a.mime,
            })
            .collect();
        if conn
            .tx
            .send(QueuedCommand {
                message: ClientMessage::Prompt {
                    text: text.clone(),
                    attachments: proto_attachments.clone(),
                },
                session_id: Some(session_id.clone()),
                generation: Some(generation),
                connection_generation: None,
            })
            .is_err()
        {
            return false;
        }
        pending.insert(session_id.clone(), generation);
        drop(pending);
        let text_is_empty = text.trim().is_empty();
        client.record_prompt(&session_id, text);
        if !proto_attachments.is_empty() {
            let shared_session = client.session_mut(&session_id);
            if let Some(msg) = shared_session.messages.last_mut() {
                if text_is_empty {
                    msg.parts.clear();
                }
                let msg_id = msg.id;
                let msg_session_id = msg.session_id;
                for attachment in proto_attachments {
                    let filename = (!attachment.path.starts_with("data:"))
                        .then(|| {
                            attachment
                                .path
                                .rsplit('/')
                                .next()
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                        })
                        .flatten();
                    msg.parts
                        .push(mew_message::Part::File(mew_message::FilePart {
                            base: mew_message::PartBase {
                                id: ulid::Ulid::new(),
                                message_id: msg_id,
                                session_id: msg_session_id,
                            },
                            mime: attachment.mime.unwrap_or_default(),
                            filename,
                            url: attachment.path,
                        }));
                }
            }
        }
        drop(client);
        sync_mobile_session_from_client_state(&conn.state);
        if let Some(listener) = conn.state.listener.lock().unwrap().clone() {
            listener.on_event(CoreEvent::SessionReloaded {
                daemon: id.node_id,
                session_id,
            });
        }
        true
    }

    /// Cancel the current turn on a daemon.
    pub fn cancel(&self, id: DaemonId) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::Cancel);
        }
    }

    /// Queue a follow-up or steer interruption message on the daemon.
    pub fn enqueue_message(
        &self,
        id: DaemonId,
        session_id: String,
        text: String,
        steer: bool,
    ) -> bool {
        let conns = self.connections.lock().unwrap();
        conns.get(&id.node_id).is_some_and(|conn| {
            conn.send(ClientMessage::EnqueueMessage {
                session_id,
                request_id: ulid::Ulid::new().to_string(),
                text,
                attachments: vec![],
                mode: if steer {
                    mew_protocol::QueueMode::Steer
                } else {
                    mew_protocol::QueueMode::FollowUp
                },
            })
        })
    }

    /// Promote a queued message to steer the running turn.
    pub fn promote_queued_message(
        &self,
        id: DaemonId,
        session_id: String,
        message_id: String,
    ) -> bool {
        let conns = self.connections.lock().unwrap();
        conns.get(&id.node_id).is_some_and(|conn| {
            conn.send(ClientMessage::UpdateQueuedMessage {
                session_id,
                id: message_id,
                text: None,
                mode: Some(mew_protocol::QueueMode::Steer),
            })
        })
    }

    /// Remove a pending queued message before it runs.
    pub fn remove_queued_message(
        &self,
        id: DaemonId,
        session_id: String,
        message_id: String,
    ) -> bool {
        let conns = self.connections.lock().unwrap();
        conns.get(&id.node_id).is_some_and(|conn| {
            conn.send(ClientMessage::RemoveQueuedMessage {
                session_id,
                id: message_id,
            })
        })
    }

    /// Respond to a permission request.
    pub fn respond_permission(&self, id: DaemonId, request_id: String, decision: Decision) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let wire_decision = match decision {
                Decision::AllowOnce => mew_protocol::PermissionDecision::AllowOnce,
                Decision::AllowSession => mew_protocol::PermissionDecision::AllowSession,
                Decision::Deny => mew_protocol::PermissionDecision::Deny,
            };
            let _ = conn.send(ClientMessage::PermissionResponse {
                request_id,
                decision: wire_decision,
            });
        }
    }

    /// Respond to an ask-user request.
    pub fn respond_ask_user(&self, id: DaemonId, request_id: String, answers: Vec<String>) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::AskUserResponse {
                request_id,
                answers,
                cancelled: false,
            });
        }
    }

    /// Close a question without cancelling the parent turn.
    pub fn cancel_ask_user(&self, id: DaemonId, request_id: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::AskUserResponse {
                request_id,
                answers: vec![],
                cancelled: true,
            });
        }
    }

    /// Respond to a goal proposal from the agent (`propose_goal`).
    pub fn respond_to_goal(&self, id: DaemonId, request_id: String, accepted: bool) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::GoalResponse {
                request_id,
                accepted,
            });
        }
    }

    /// List sessions on a daemon.
    pub fn list_sessions(&self, id: DaemonId) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::ListSessions);
        }
    }

    /// Create a new session on a daemon.
    pub fn new_session(&self, id: DaemonId, cwd: Option<String>, scratch: bool) {
        let conns = self.connections.lock().unwrap();
        let accepted = if let Some(conn) = conns.get(&id.node_id).filter(|conn| {
            conn.state.client_state.lock().unwrap().connection
                == Some(mew_client_core::ConnectionStatus::Connected)
        }) {
            conn.state.invalidate_session_commands();
            *conn.state.requested_session.lock().unwrap() = None;
            conn.send(ClientMessage::NewSession {
                cwd: if scratch { None } else { cwd },
                scratch,
                client_kind: mew_protocol::ClientKind::Mobile,
            })
        } else {
            false
        };
        drop(conns);
        if !accepted {
            if let Some(listener) = self.listener.lock().unwrap().clone() {
                listener.on_event(CoreEvent::SessionCreationFailed {
                    daemon: id.node_id,
                    message: "Connect to this machine before starting a conversation.".into(),
                });
            }
        }
    }

    /// Fetch a staged artifact file from a daemon over the protocol.
    /// Response arrives as `CoreEvent::ArtifactFileLoaded`.
    pub fn read_artifact(
        &self,
        id: DaemonId,
        request_id: String,
        session_id: String,
        artifact_id: String,
        path: String,
    ) {
        let conns = self.connections.lock().unwrap();
        let sent = if let Some(conn) = conns.get(&id.node_id) {
            conn.send(ClientMessage::ReadArtifact {
                request_id: request_id.clone(),
                session_id,
                artifact_id,
                path,
            })
        } else {
            false
        };
        drop(conns);
        if !sent {
            if let Some(listener) = self.listener.lock().unwrap().clone() {
                listener.on_event(CoreEvent::ArtifactFileLoaded {
                    daemon: id.node_id,
                    request_id,
                    mime: String::new(),
                    data_base64: String::new(),
                    error: Some("Not connected to daemon.".into()),
                });
            }
        }
    }

    /// Request the list of known projects (recent session cwds + workspace.roots).
    /// Response arrives as a `CoreEvent::ProjectList` event.
    pub fn list_projects(&self, id: DaemonId) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::ListProjects);
        }
    }

    /// List files in a directory on the daemon. The result arrives as a
    /// `CoreEvent::DirListing` event.
    pub fn list_dir(&self, id: DaemonId, session_id: String, path: Option<String>) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::ListDir {
                session_id,
                path,
                scoped_errors: false,
            });
        }
    }

    /// Read a bounded file preview in a session's workspace. Results arrive as
    /// `CoreEvent::FilePreviewLoaded` or `CoreEvent::FilePreviewFailed`.
    pub fn read_file_preview(
        &self,
        id: DaemonId,
        session_id: String,
        path: String,
        max_bytes: Option<u64>,
    ) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::ReadFilePreview {
                session_id,
                path,
                max_bytes,
                scoped_errors: true,
            });
        }
    }

    /// Read a workspace file (image, video, zip, etc.) as base64 bytes.
    /// Response arrives as `CoreEvent::FileBytesLoaded`.
    pub fn read_file_bytes(
        &self,
        id: DaemonId,
        session_id: String,
        path: String,
        request_id: String,
    ) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| {
                conn.send(ClientMessage::ReadFileBytes {
                    session_id,
                    path,
                    request_id,
                })
            })
    }

    /// List available skills and subagents for the attached session.
    /// Response arrives as `CoreEvent::MentionCandidates`.
    pub fn list_mention_candidates(&self, id: DaemonId) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::ListMentionCandidates);
        }
    }

    /// Read changes from the confirmed session's daemon workspace.
    /// Returns false when the attachment cannot accept the request.
    pub fn read_session_diff(&self, id: DaemonId, session_id: String, request_id: String) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| {
                conn.send(ClientMessage::ReadSessionDiff {
                    session_id,
                    request_id,
                })
            })
    }

    /// Request one older page without redirecting an unconfirmed attachment.
    pub fn load_older_history(&self, id: DaemonId, session_id: String) -> bool {
        let conns = self.connections.lock().unwrap();
        let Some(conn) = conns.get(&id.node_id) else {
            return false;
        };
        let before = conn
            .state
            .client_state
            .lock()
            .unwrap()
            .session(&session_id)
            .and_then(|session| session.history_before);
        let Some(before) = before.filter(|before| *before > 0) else {
            return false;
        };
        if conn.state.history_pending.swap(true, Ordering::Relaxed) {
            return false;
        }
        if !conn.send(ClientMessage::LoadSessionHistory {
            session_id,
            before,
            limit: mew_protocol::MOBILE_HISTORY_PAGE_LIMIT,
        }) {
            conn.state.history_pending.store(false, Ordering::Relaxed);
            return false;
        }
        true
    }

    /// List available models from the daemon.
    pub fn list_models(&self, id: DaemonId) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::ListModels);
        }
    }

    /// Switch the active session to a different model.
    pub fn switch_model(&self, id: DaemonId, provider: String, model: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::SwitchModel { provider, model });
        }
    }

    /// Set the permission mode for the active session.
    pub fn set_permission_mode(&self, id: DaemonId, mode: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::SetPermissionMode { mode });
        }
    }

    /// Send a slash command to the daemon. Response comes as SlashResult event.
    pub fn slash_command(&self, id: DaemonId, command: String) -> bool {
        let conns = self.connections.lock().unwrap();
        let Some(conn) = conns.get(&id.node_id) else {
            return false;
        };
        conn.send(ClientMessage::SlashCommand { command })
    }

    /// Set the thinking variant for the active session.
    pub fn set_thinking_variant(&self, id: DaemonId, variant: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::SetThinkingVariant { variant });
        }
    }

    /// List available personas for the active session.
    /// Response arrives as `PersonaList` event.
    pub fn list_personas(&self, id: DaemonId) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::ListPersonas);
        }
    }

    /// Switch the active session to a different persona.
    /// Confirmation arrives as `PersonaSwitched` event.
    pub fn switch_persona(&self, id: DaemonId, name: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::SwitchPersona { name });
        }
    }

    /// Read automation values without requiring an attached session.
    pub fn read_automation_settings(&self, id: DaemonId) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| conn.send(ClientMessage::ReadAutomationSettings))
    }

    /// Read daemon-owned defaults and authorized devices without attaching a chat.
    pub fn read_daemon_settings(&self, id: DaemonId, request_id: String) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| conn.send(ClientMessage::ReadDaemonSettings { request_id }))
    }

    pub fn save_session_defaults(
        &self,
        id: DaemonId,
        session_id: String,
        request_id: String,
    ) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| {
                conn.send(ClientMessage::SaveSessionDefaults {
                    session_id,
                    request_id,
                })
            })
    }

    pub fn reset_session_defaults(&self, id: DaemonId, request_id: String) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| conn.send(ClientMessage::ResetSessionDefaults { request_id }))
    }

    pub fn revoke_device(&self, id: DaemonId, device_id: String, request_id: String) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| {
                conn.send(ClientMessage::RevokeDevice {
                    device_id,
                    request_id,
                })
            })
    }

    /// Enable or disable titles for prompts from this connection.
    pub fn set_auto_title(&self, id: DaemonId, enabled: bool) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| conn.send(ClientMessage::SetAutoTitle { enabled }))
    }

    /// Enable or disable idle summaries across the daemon.
    pub fn set_auto_summary(&self, id: DaemonId, enabled: bool) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| conn.send(ClientMessage::SetAutoSummary { enabled }))
    }

    /// Rename a session.
    pub fn rename_session(&self, id: DaemonId, session_id: String, title: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::RenameSession { session_id, title });
        }
    }

    /// Archive or unarchive a session.
    pub fn archive_session(&self, id: DaemonId, session_id: String, archived: bool) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::ArchiveSession {
                session_id,
                archived,
            });
        }
    }

    /// Pin or unpin a session.
    pub fn pin_session(&self, id: DaemonId, session_id: String, pinned: bool) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::PinSession { session_id, pinned });
        }
    }

    /// Delete a session from disk.
    pub fn delete_session(&self, id: DaemonId, session_id: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::DeleteSession { session_id });
        }
    }

    /// Create a session organization group on the daemon.
    pub fn create_group(&self, id: DaemonId, name: String, color: Option<String>) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::CreateGroup { name, color });
        }
    }

    /// Rename, recolor, or reorder a session organization group.
    pub fn update_group(
        &self,
        id: DaemonId,
        group_id: String,
        name: Option<String>,
        color: Option<String>,
        order: Option<u32>,
    ) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::UpdateGroup {
                group_id,
                name,
                color,
                order,
            });
        }
    }

    /// Delete a session organization group (sessions become ungrouped).
    pub fn delete_group(&self, id: DaemonId, group_id: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::DeleteGroup { group_id });
        }
    }

    /// Assign or remove a session from a group.
    pub fn assign_session_group(
        &self,
        id: DaemonId,
        session_id: String,
        group_id: Option<String>,
        position: Option<u32>,
    ) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::AssignSessionGroup {
                session_id,
                group_id,
                position,
            });
        }
    }

    /// Ask the daemon to regenerate a session's title.
    pub fn regenerate_title(&self, id: DaemonId, session_id: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::RegenerateTitle { session_id });
        }
    }

    /// Remove a flagged file from the session's review list.
    pub fn unflag_file(&self, id: DaemonId, session_id: String, path: String) {
        let conns = self.connections.lock().unwrap();
        if let Some(conn) = conns.get(&id.node_id) {
            let _ = conn.send(ClientMessage::UnflagFile { session_id, path });
        }
    }

    /// Open a native PTY terminal shell on the daemon.
    pub fn terminal_open(
        &self,
        id: DaemonId,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
        cwd: Option<String>,
    ) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| {
                conn.send(ClientMessage::TerminalOpen {
                    rows,
                    cols,
                    pixel_width,
                    pixel_height,
                    cwd,
                })
            })
    }

    /// List live daemon-owned PTY terminals.
    pub fn terminal_list(&self, id: DaemonId) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| conn.send(ClientMessage::TerminalList))
    }

    /// Attach to an existing daemon-owned PTY terminal and replay its buffer.
    pub fn terminal_attach(
        &self,
        id: DaemonId,
        terminal_id: String,
        rows: Option<u16>,
        cols: Option<u16>,
        pixel_width: u16,
        pixel_height: u16,
    ) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| {
                conn.send(ClientMessage::TerminalAttach {
                    terminal_id,
                    rows,
                    cols,
                    pixel_width,
                    pixel_height,
                })
            })
    }

    /// Detach from a daemon-owned PTY terminal without terminating it.
    pub fn terminal_detach(&self, id: DaemonId, terminal_id: String) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| conn.send(ClientMessage::TerminalDetach { terminal_id }))
    }

    /// Write raw bytes to an active PTY terminal's stdin (encoded as base64 on the wire).
    pub fn terminal_input(&self, id: DaemonId, terminal_id: String, bytes: Vec<u8>) -> bool {
        let data_base64 = Some(mew_protocol::encode_terminal_bytes(&bytes));
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| {
                conn.send(ClientMessage::TerminalInput {
                    terminal_id,
                    bytes: Vec::new(),
                    data_base64,
                })
            })
    }

    /// Resize an active PTY terminal grid (with optional pixel dimensions).
    pub fn terminal_resize(
        &self,
        id: DaemonId,
        terminal_id: String,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| {
                conn.send(ClientMessage::TerminalResize {
                    terminal_id,
                    rows,
                    cols,
                    pixel_width,
                    pixel_height,
                })
            })
    }

    /// Close and terminate an active PTY terminal shell.
    pub fn terminal_close(&self, id: DaemonId, terminal_id: String) -> bool {
        self.connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .is_some_and(|conn| conn.send(ClientMessage::TerminalClose { terminal_id }))
    }

    /// Set the event listener. Events are delivered on the tokio runtime.
    /// Also updates existing connections so set_listener works after connect.
    pub fn set_listener(&self, listener: Arc<dyn CoreListener>) {
        *self.listener.lock().unwrap() = Some(listener.clone());
        // Push into all active connection states so the background tasks
        // pick up the new listener on the next event.
        let conns = self.connections.lock().unwrap();
        for conn in conns.values() {
            *conn.state.listener.lock().unwrap() = Some(listener.clone());
        }
    }

    /// Get a full snapshot of a daemon's state.
    pub fn snapshot(&self, id: DaemonId) -> Option<DaemonSnapshot> {
        let conns = self.connections.lock().unwrap();
        let conn = conns.get(&id.node_id)?;
        let attached = conn
            .state
            .client_state
            .lock()
            .unwrap()
            .attached_session
            .clone();
        let session_state = conn.state.session_state.lock().unwrap();
        let models = conn.state.models.lock().unwrap().clone();
        let daemon_version = conn.state.daemon_version.lock().unwrap().clone();
        let title = conn.state.session_title.lock().unwrap().clone();
        let permission_mode = conn.state.permission_mode.lock().unwrap().clone();
        let current_model = conn.state.current_model.lock().unwrap().clone();
        let current_provider = conn.state.current_provider.lock().unwrap().clone();
        let thinking_variant = conn.state.thinking_variant.lock().unwrap().clone();
        let current_persona = conn.state.current_persona.lock().unwrap().clone();
        let available_personas = conn.state.available_personas.lock().unwrap().clone();

        let (groups, flagged_files) = {
            let client = conn.state.client_state.lock().unwrap();
            let groups = client
                .groups
                .iter()
                .map(|g| crate::events::GroupInfo {
                    id: g.id.clone(),
                    name: g.name.clone(),
                    color: g.color.clone(),
                    order: g.order,
                })
                .collect();
            let flagged_files = attached
                .as_deref()
                .and_then(|sid| client.session(sid))
                .map(|s| {
                    s.flagged_files
                        .iter()
                        .map(|f| crate::events::FlaggedFileInfo {
                            path: f.path.clone(),
                            reason: f.reason.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            (groups, flagged_files)
        };

        let mut snap = DaemonSnapshot {
            attached_session: attached.clone(),
            models,
            daemon_version,
            permission_mode,
            current_model,
            current_provider,
            thinking_variant,
            current_persona,
            available_personas,
            automation_settings: *conn.state.automation_settings.lock().unwrap(),
            groups,
            flagged_files,
            ..Default::default()
        };
        if let Some(ss) = session_state.as_ref() {
            snap.sessions.push(state::SessionInfo {
                session_id: ss.session_id.clone(),
                title: title.unwrap_or_default(),
                messages: ss.messages.clone(),
                running: ss.running,
                usage_cost: ss.usage_cost,
                pending_permissions: ss.pending_permissions,
                pending_questions: ss.pending_questions,
                input_tokens: ss.input_tokens,
                output_tokens: ss.output_tokens,
                turns: ss.turns,
                todos: ss.todos.clone(),
                history_before: ss.shared.history_before.map(|cursor| cursor as u64),
                subagents: ss.shared.subagents.iter().map(Into::into).collect(),
                jobs: ss.shared.jobs.iter().map(Into::into).collect(),
            });
            let client = conn.state.client_state.lock().unwrap();
            if let Some(session) = client.session(&ss.session_id) {
                for action in &session.pending_actions {
                    use mew_client_core::ActionKind;
                    let permission = match &action.kind {
                        ActionKind::Permission { tool_name, input } => Some((
                            tool_name.clone(),
                            serde_json::to_string_pretty(input).unwrap_or_default(),
                        )),
                        ActionKind::WorkspacePermission { path } => {
                            Some(("workspace_escape".into(), path.clone()))
                        }
                        ActionKind::SubagentPermission {
                            tool_name, input, ..
                        } => Some((
                            format!("subagent:{tool_name}"),
                            serde_json::to_string_pretty(input).unwrap_or_default(),
                        )),
                        ActionKind::AskUser {
                            call_id,
                            questions,
                            subagent,
                        } => {
                            snap.pending_ask_user.push(state::PendingAskUser {
                                subagent: subagent.as_ref().map(Into::into),
                                daemon: id.node_id.clone(),
                                request_id: action.request_id.clone(),
                                session_id: ss.session_id.clone(),
                                call_id: call_id.clone(),
                                questions: questions
                                    .iter()
                                    .map(|question| question.prompt.clone())
                                    .collect(),
                            });
                            None
                        }
                        ActionKind::GoalApproval { .. } => None,
                    };
                    if let Some((tool_name, input)) = permission {
                        snap.pending_permissions.push(state::PendingPermission {
                            daemon: id.node_id.clone(),
                            request_id: action.request_id.clone(),
                            session_id: ss.session_id.clone(),
                            tool_name,
                            input,
                        });
                    }
                }
            }
        }
        Some(snap)
    }
}

#[derive(Default)]
struct TextDeltaBuffer {
    origin: Option<(String, String)>,
    text: String,
}

impl TextDeltaBuffer {
    fn push(
        &mut self,
        daemon: &str,
        session_id: String,
        part_id: String,
        delta: String,
    ) -> Option<CoreEvent> {
        let same_origin = self
            .origin
            .as_ref()
            .is_some_and(|(session, part)| session == &session_id && part == &part_id);
        let previous = if same_origin { None } else { self.take(daemon) };
        if self.origin.is_none() {
            self.origin = Some((session_id, part_id));
        }
        self.text.push_str(&delta);
        previous
    }

    fn take(&mut self, daemon: &str) -> Option<CoreEvent> {
        let (session_id, part_id) = self.origin.take()?;
        if self.text.is_empty() {
            return None;
        }
        Some(CoreEvent::TextDelta {
            daemon: daemon.to_owned(),
            session_id,
            part_id,
            delta: std::mem::take(&mut self.text),
        })
    }
}

/// Outcome of a single `connect_and_run` attempt.
///
/// Carries the reason the connection ended so the reconnect loop can
/// surface it in the `Backoff` status event. `Err` is reserved for
/// failures to establish the connection (connect / open_bi / handshake);
/// mid-stream drops are `Ok(Dropped)` with a descriptive reason.
enum ConnOutcome {
    /// The user (or daemon-removal) closed our outbound channel — stop.
    UserDisconnected,
    /// The connection dropped mid-stream. Retry, surfacing `reason`.
    Dropped { reason: String },
}

fn set_shared_connection_status(
    conn_state: &Arc<ConnState>,
    status: mew_client_core::ConnectionStatus,
) {
    let mut client = conn_state.client_state.lock().unwrap();
    if status != mew_client_core::ConnectionStatus::Connected {
        conn_state.session_requests.lock().unwrap().clear();
        *conn_state.legacy_session_error.lock().unwrap() = None;
        conn_state
            .connection_generation
            .fetch_add(1, Ordering::Relaxed);
        conn_state.invalidate_session_commands();
        client.attached_session = None;
        *conn_state.automation_settings.lock().unwrap() = None;
    }
    let event = client.set_connection_status(status);
    drop(client);
    conn_state.push_shared_event(event);
}

/// Drop a pairing credential the daemon has already consumed.
fn clear_persisted_pairing_token(registry: &Mutex<DaemonRegistry>, node_id: &str) {
    let cleared = registry.lock().unwrap().clear_pairing_token(&DaemonId {
        node_id: node_id.to_owned(),
    });
    if let Err(error) = cleared {
        warn!(daemon = %node_id, error = %error, "could not clear the consumed pairing token");
    }
}

/// Verify compatibility before announcing a connection or attaching a session.
async fn verify_daemon_protocol<S>(
    ws: &mut tokio_tungstenite::WebSocketStream<S>,
) -> anyhow::Result<ServerMessage>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    tokio::time::timeout(Duration::from_secs(10), async {
        ws.send(Message::Text(mew_protocol::encode_json(&ClientMessage::Ping)?)).await?;
        loop {
            let frame = ws.next().await.context("daemon closed during protocol handshake")??;
            match frame {
                Message::Text(text) => {
                    let message = mew_protocol::decode_json::<ServerMessage>(&text)
                        .context("invalid daemon protocol handshake")?;
                    match &message {
                        ServerMessage::Pong { protocol_version, .. } => {
                            anyhow::ensure!(
                                *protocol_version == mew_protocol::PROTOCOL_VERSION,
                                "incompatible daemon protocol version {protocol_version} (expected {}); update or restart the daemon and app",
                                mew_protocol::PROTOCOL_VERSION,
                            );
                            return Ok(message);
                        }
                        ServerMessage::RemoteReady { .. } => {}
                        ServerMessage::Error { message } => anyhow::bail!("daemon protocol handshake failed: {message}"),
                        _ => anyhow::bail!("unexpected daemon protocol handshake response"),
                    }
                }
                Message::Close(_) => anyhow::bail!("daemon closed during protocol handshake"),
                _ => {}
            }
        }
    }).await.context("daemon protocol handshake timed out")?
}

/// Connect to a daemon over iroh and run the message loop.
///
/// This function owns the WebSocket connection and processes incoming
/// `ServerMessage`s, translating them to `CoreEvent`s and updating
/// `SessionState` in the shared `ConnState`.
async fn connect_and_run(
    endpoint: &Endpoint,
    daemon_id: &str,
    node_id: &str,
    pairing_token: &mut Option<String>,
    registry: &Arc<Mutex<DaemonRegistry>>,
    rx: &mut mpsc::UnboundedReceiver<QueuedCommand>,
    conn_state: &Arc<ConnState>,
) -> Result<ConnOutcome> {
    let emit_event = |event: CoreEvent| {
        if let Some(ref l) = *conn_state.listener.lock().unwrap() {
            l.on_event(event);
        }
    };

    set_shared_connection_status(conn_state, mew_client_core::ConnectionStatus::Connecting);
    emit_event(CoreEvent::DaemonStatusChanged {
        daemon: daemon_id.to_string(),
        status: DaemonStatus::Connecting,
    });

    let mut ws = mew_client_core::dial_iroh_ws(endpoint, node_id).await?;

    // Iroh connections must complete the daemon's transport-level handshake
    // before sending normal protocol messages. A node that is already paired
    // authenticates through the daemon's device record, so only a first-time
    // connection needs the invite credential.
    let hello = mew_protocol::encode_json(&ClientMessage::RemoteHello {
        token: pairing_token.clone(),
        device_name: "mew mobile".to_string(),
    })?;
    ws.send(Message::Text(hello)).await?;

    let pong = verify_daemon_protocol(&mut ws).await?;
    // The daemon consumed the credential during this handshake, whether it
    // matched an invite or the device record. Forget it before any reconnect:
    // replaying it only produces "remote pairing credentials were rejected".
    if pairing_token.take().is_some() {
        clear_persisted_pairing_token(registry, daemon_id);
    }
    set_shared_connection_status(conn_state, mew_client_core::ConnectionStatus::Connected);
    emit_event(CoreEvent::DaemonStatusChanged {
        daemon: daemon_id.to_string(),
        status: DaemonStatus::Connected,
    });
    for event in translate_message(&pong, conn_state, &mut None, daemon_id) {
        emit_event(event);
    }

    // If we have a previously-attached session, re-send AttachSession so the
    // daemon replays the newest history page (spec: reconnect re-attach).
    let reattach = conn_state.requested_session.lock().unwrap().clone();
    if let Some(session_id) = reattach {
        let command = ClientMessage::AttachSession {
            session_id,
            client_kind: mew_protocol::ClientKind::Mobile,
        };
        let generation = conn_state.attachment_generation.load(Ordering::Relaxed);
        let attach_msg = mew_protocol::encode_json(&command)?;
        ws.send(Message::Text(attach_msg)).await?;
        conn_state.record_session_request(&command, generation);
    }

    let mut last_sent_prompt: Option<String> = None;
    let mut user_disconnected = false;
    // Reason the connection dropped (set on every non-user break). Surfaced
    // via ConnOutcome::Dropped so the reconnect loop can show it in Backoff.
    let mut drop_reason: Option<String> = None;

    // TextDelta coalescing buffer (spec note #8).
    let mut delta_buffer = TextDeltaBuffer::default();
    let mut last_flush = tokio::time::Instant::now();
    const FLUSH_INTERVAL: Duration = Duration::from_millis(16);

    loop {
        tokio::select! {
            // Forward client messages to the daemon.
            msg = rx.recv() => {
                match msg {
                    Some(queued) => {
                        if !queued.ready(conn_state) {
                            if let (Some(session_id), Some(generation)) = (&queued.session_id, queued.generation) {
                                if matches!(queued.message, ClientMessage::Prompt { .. }) { conn_state.release_submission(session_id, generation); }
                            }
                            if let Some(event) = queued.delivery_failure(daemon_id, "Message was not sent", "The session connection changed. Reattach and retry.") {
                                emit_event(event);
                            }
                            continue;
                        }
                        let client_msg = &queued.message;
                        // Track last sent prompt for UserMessage dedup.
                        if let ClientMessage::Prompt { text, .. } = client_msg {
                            last_sent_prompt = Some(text.clone());
                        }
                        let json = mew_protocol::encode_json(client_msg)?;
                        if ws.send(Message::Text(json)).await.is_err() {
                            if let (Some(session_id), Some(generation)) = (&queued.session_id, queued.generation) {
                                if matches!(client_msg, ClientMessage::Prompt { .. }) { conn_state.release_submission(session_id, generation); }
                            }
                            if let Some(event) = queued.delivery_failure(daemon_id, "Message delivery interrupted", "Check the session history after reconnecting before retrying.") {
                                emit_event(event);
                            }
                            drop_reason = Some("failed to send message to daemon".to_string());
                            break;
                        }
                        conn_state.record_session_request(client_msg,
                            queued.generation.unwrap_or_else(|| conn_state.attachment_generation.load(Ordering::Relaxed)));
                    }
                    None => { user_disconnected = true; break; }, // Channel closed — daemon removed.
                }
            }
            // Receive server messages.
            msg = ws.next() => {
                let ws_msg = match msg {
                    Some(Ok(m)) => m,
                    Some(Err(e)) => {
                        warn!(daemon = %daemon_id, error = %e, "ws error");
                        drop_reason = Some(format!("connection error: {e}"));
                        break;
                    }
                    None => {
                        info!(daemon = %daemon_id, "ws stream ended");
                        drop_reason = Some("connection closed".to_string());
                        break;
                    }
                };

                let text = match ws_msg {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => {
                        // tungstenite queues the close reply while reading it.
                        let _ = tokio::time::timeout(Duration::from_millis(100), ws.flush()).await;
                        info!(daemon = %daemon_id, "connection closed by daemon");
                        drop_reason = Some("closed by daemon".to_string());
                        break;
                    }
                    _ => continue,
                };

                // Lenient decode (spec note #7).
                let server_msg = match decode_server_message_lenient(&text) {
                    Ok(Some(msg)) => msg,
                    Ok(None) => continue, // Dropped unknown frame.
                    Err(e) => {
                        warn!(daemon = %daemon_id, error = %e, "invalid JSON frame");
                        continue;
                    }
                };

                // Reduce ServerMessage into the shared client state first.
                // CoreEvent remains a compatibility projection for mobile.
                let events = translate_message(
                    &server_msg,
                    conn_state,
                    &mut last_sent_prompt,
                    daemon_id,
                );

                if !events.iter().any(|e| matches!(e, CoreEvent::TextDelta { .. })) {
                    if let Some(event) = delta_buffer.take(daemon_id) {
                        emit_event(event);
                    }
                }
                for event in events {
                    if let CoreEvent::TextDelta { session_id, part_id, delta, .. } = event {
                        if let Some(previous) = delta_buffer.push(daemon_id, session_id, part_id, delta) {
                            emit_event(previous);
                        }
                        if last_flush.elapsed() >= FLUSH_INTERVAL {
                            if let Some(event) = delta_buffer.take(daemon_id) {
                                emit_event(event);
                            }
                            last_flush = tokio::time::Instant::now();
                        }
                    } else {
                        emit_event(event);
                    }
                }
            }
        }
    }

    if let Some(event) = delta_buffer.take(daemon_id) {
        emit_event(event);
    }

    Ok(if user_disconnected {
        ConnOutcome::UserDisconnected
    } else {
        ConnOutcome::Dropped {
            reason: drop_reason.unwrap_or_else(|| "unknown reason".to_string()),
        }
    })
}

/// Translate a `ServerMessage` into zero or more `CoreEvent`s, updating
/// the shared `ConnState` as needed.
fn translate_message(
    msg: &ServerMessage,
    conn_state: &Arc<ConnState>,
    last_sent_prompt: &mut Option<String>,
    daemon_id: &str,
) -> Vec<CoreEvent> {
    use mew_protocol::ServerMessage;
    let d = daemon_id.to_string();
    let mut events = Vec::new();
    if let ServerMessage::Error { message } = msg {
        // Older daemons cannot correlate unknown management commands. Let the
        // settings request expire without reducing their decoder error as a
        // failure of the attached chat.
        if message
            .strip_prefix("invalid message: unknown variant `")
            .and_then(|rest| rest.split_once('`'))
            .is_some_and(|(command, _)| {
                matches!(
                    command,
                    "read_daemon_settings"
                        | "save_session_defaults"
                        | "reset_session_defaults"
                        | "revoke_device"
                )
            })
        {
            return events;
        }
        let mut legacy_error = conn_state.legacy_session_error.lock().unwrap();
        if legacy_error.as_ref() == Some(message) {
            *legacy_error = None;
            return events;
        }
    }
    if let ServerMessage::SessionOperationFailed {
        operation,
        session_id,
        message,
    } = msg
    {
        *conn_state.legacy_session_error.lock().unwrap() = Some(message.clone());
        let mut requests = conn_state.session_requests.lock().unwrap();
        let matches = requests.front().is_some_and(|request| {
            request.operation == *operation && request.session_id == *session_id
        });
        if !matches {
            return events;
        }
        let request = requests.pop_front().unwrap();
        drop(requests);
        if request.generation != conn_state.attachment_generation.load(Ordering::Relaxed) {
            return events;
        }
        let attached = conn_state
            .client_state
            .lock()
            .unwrap()
            .attached_session
            .clone();
        *conn_state.requested_session.lock().unwrap() = attached.clone();
        conn_state.confirmed_generation.store(
            if attached.is_some() {
                request.generation
            } else {
                u64::MAX
            },
            Ordering::Relaxed,
        );
        match (operation, session_id) {
            (mew_protocol::SessionOperation::Create, None) => {
                events.push(CoreEvent::SessionCreationFailed {
                    daemon: d,
                    message: message.clone(),
                })
            }
            (mew_protocol::SessionOperation::Attach, Some(session_id)) => {
                events.push(CoreEvent::SessionAttachmentFailed {
                    daemon: d,
                    session_id: session_id.clone(),
                    message: message.clone(),
                })
            }
            _ => {}
        }
        return events;
    }
    let mut created_session = false;
    if let ServerMessage::SessionReady { session_id, .. } = msg {
        let mut requests = conn_state.session_requests.lock().unwrap();
        if let Some(request) = requests.front() {
            if request.operation == mew_protocol::SessionOperation::Attach
                && request.session_id.as_ref() != Some(session_id)
            {
                return events;
            }
            let request = requests.pop_front().unwrap();
            if request.generation != conn_state.attachment_generation.load(Ordering::Relaxed) {
                return events;
            }
            created_session = request.operation == mew_protocol::SessionOperation::Create;
        } else if conn_state
            .requested_session
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|requested| requested != session_id)
        {
            return events;
        }
    }
    if let ServerMessage::SessionHistoryPage {
        session_id,
        next_cursor,
        replace,
        ..
    } = msg
    {
        let client = conn_state.client_state.lock().unwrap();
        let before = client
            .session(session_id)
            .and_then(|session| session.history_before);
        if client.attached_session.as_ref() != Some(session_id)
            || conn_state.requested_session.lock().unwrap().as_ref() != Some(session_id)
            || conn_state.confirmed_generation.load(Ordering::Relaxed)
                != conn_state.attachment_generation.load(Ordering::Relaxed)
            || (!replace
                && (before.is_none()
                    || next_cursor.is_some_and(|next| before.is_some_and(|before| next >= before))
                    || !conn_state.history_pending.swap(false, Ordering::Relaxed)))
        {
            return events;
        }
    }
    if matches!(msg, ServerMessage::SessionHistory { .. }) {
        let client = conn_state.client_state.lock().unwrap();
        if client.attached_session != *conn_state.requested_session.lock().unwrap()
            || conn_state.confirmed_generation.load(Ordering::Relaxed)
                != conn_state.attachment_generation.load(Ordering::Relaxed)
        {
            return events;
        }
    }
    if matches!(
        msg,
        ServerMessage::SessionReady { .. }
            | ServerMessage::Error { .. }
            | ServerMessage::ErrorEvent { .. }
    ) {
        conn_state.history_pending.store(false, Ordering::Relaxed);
    }
    if matches!(msg, ServerMessage::SessionReady { .. }) {
        conn_state
            .confirmed_generation
            .store(u64::MAX, Ordering::Relaxed);
    }

    let shared_events = conn_state
        .client_state
        .lock()
        .unwrap()
        .apply_server_message(msg.clone());
    conn_state.push_shared_events(shared_events);
    match msg {
        ServerMessage::SessionActivityChanged {
            session_id,
            activity: mew_protocol::SessionState::Running,
            ..
        }
        | ServerMessage::SessionAlert {
            session_id,
            kind: mew_protocol::AlertKind::TurnComplete | mew_protocol::AlertKind::TurnFailed,
            ..
        } => {
            conn_state
                .pending_submissions
                .lock()
                .unwrap()
                .remove(session_id);
        }
        ServerMessage::Error { .. } | ServerMessage::ErrorEvent { .. } => {
            if let Some(session_id) = conn_state
                .client_state
                .lock()
                .unwrap()
                .attached_session
                .as_deref()
            {
                conn_state
                    .pending_submissions
                    .lock()
                    .unwrap()
                    .remove(session_id);
            }
        }
        _ => {}
    }

    // Project the canonical reduction before reading per-message metadata.
    if matches!(msg, ServerMessage::Provider { .. }) {
        sync_mobile_session_from_client_state(conn_state);
    }

    match msg {
        ServerMessage::Pong { version, .. } => {
            *conn_state.daemon_version.lock().unwrap() = Some(version.clone());
            events.push(CoreEvent::DaemonVersion {
                daemon: d,
                version: version.clone(),
            });
        }

        ServerMessage::SessionReady {
            session_id,
            model,
            provider,
            permission_mode,
            ..
        } => {
            let mut requested = conn_state.requested_session.lock().unwrap();
            if requested.is_none() {
                *requested = Some(session_id.clone());
            }
            drop(requested);
            conn_state
                .pending_submissions
                .lock()
                .unwrap()
                .remove(session_id);
            *conn_state.session_state.lock().unwrap() = Some(SessionState::new(session_id.clone()));
            // Capture current model/provider/permission_mode from SessionReady.
            *conn_state.current_model.lock().unwrap() = model.clone();
            *conn_state.current_provider.lock().unwrap() = provider.clone();
            *conn_state.permission_mode.lock().unwrap() = permission_mode.clone();
            if let Some(pm) = &permission_mode {
                if let Some(ss) = conn_state.session_state.lock().unwrap().as_mut() {
                    ss.permission_mode = Some(pm.clone());
                }
            }
            if created_session {
                events.push(CoreEvent::SessionCreated {
                    daemon: d.clone(),
                    session_id: session_id.clone(),
                });
            }
            events.push(CoreEvent::SessionReady {
                daemon: d.clone(),
                session_id: session_id.clone(),
            });
            events.push(CoreEvent::SessionReloaded {
                daemon: d.clone(),
                session_id: session_id.clone(),
            });
            // Emit mode/model events so Swift seeds UI immediately.
            if let Some(mode) = permission_mode {
                events.push(CoreEvent::PermissionModeChanged {
                    daemon: d.clone(),
                    mode: mode.clone(),
                });
            }
            if let (Some(p), Some(m)) = (provider, model) {
                events.push(CoreEvent::ModelSwitched {
                    daemon: d.clone(),
                    provider: p.clone(),
                    model: m.clone(),
                });
            }
        }

        ServerMessage::SessionList { sessions } => {
            let summaries: Vec<_> = sessions
                .iter()
                .map(|s| events::SessionSummary {
                    session_id: s.session_id.clone(),
                    title: s
                        .title
                        .clone()
                        .or_else(|| s.first_message.clone())
                        .unwrap_or_else(|| s.session_id.clone()),
                    state: format!("{:?}", s.state).to_lowercase(),
                    archived: s.archived,
                    pinned: s.pinned,
                    pending_permissions: s.pending_permissions,
                    pending_questions: s.pending_questions,
                    usage_cost: s.usage.as_ref().map(|u| u.cost).unwrap_or(0.0),
                    cwd: s.cwd.clone(),
                    scratch: s.scratch,
                    model: s.model.clone(),
                    provider: s.provider.clone(),
                    created_at: s.created_at,
                    last_message_at: s.last_message_at,
                    last_turn_failed: s.last_turn_failed,
                    group_id: s.group_id.clone(),
                    input_tokens: s.usage.as_ref().map(|u| u.input_tokens).unwrap_or(0),
                    output_tokens: s.usage.as_ref().map(|u| u.output_tokens).unwrap_or(0),
                    turns: s.usage.as_ref().map(|u| u.turns).unwrap_or(0),
                    context_tokens: s.context_tokens,
                })
                .collect();
            events.push(CoreEvent::SessionList {
                daemon: d,
                sessions: summaries,
            });
        }

        ServerMessage::ProjectList { projects } => {
            let infos: Vec<_> = projects
                .iter()
                .map(|p| events::ProjectInfo {
                    path: p.path.clone(),
                    display_name: p.display_name.clone(),
                    session_count: p.session_count,
                    last_used_at: p.last_used_at,
                })
                .collect();
            events.push(CoreEvent::ProjectList {
                daemon: d,
                projects: infos,
            });
        }

        ServerMessage::DirListing {
            session_id,
            path,
            entries,
        } => {
            let entries: Vec<events::DirEntry> = entries
                .iter()
                .map(|e| events::DirEntry {
                    name: e.name.clone(),
                    is_dir: e.is_dir,
                    size: e.size,
                })
                .collect();
            events.push(CoreEvent::DirListing {
                daemon: d,
                session_id: session_id.clone(),
                path: path.clone(),
                entries,
            });
        }

        ServerMessage::FilePreview {
            session_id,
            path,
            content,
            truncated,
            language,
        } => {
            let resolved_session = session_id.clone().unwrap_or_else(|| {
                conn_state
                    .session_state
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|s| s.session_id.clone())
                    .unwrap_or_default()
            });
            events.push(CoreEvent::FilePreviewLoaded {
                daemon: d,
                session_id: resolved_session,
                path: path.clone(),
                content: content.clone(),
                truncated: *truncated,
                language: language.clone(),
            });
        }

        ServerMessage::FilePreviewError {
            session_id,
            path,
            error,
        } => {
            events.push(CoreEvent::FilePreviewFailed {
                daemon: d,
                session_id: session_id.clone(),
                path: path.clone(),
                error: error.clone(),
            });
        }

        ServerMessage::FileBytes {
            request_id,
            session_id,
            path,
            mime,
            data_base64,
            size,
            error,
        } => {
            events.push(CoreEvent::FileBytesLoaded {
                daemon: d,
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                path: path.clone(),
                mime: mime.clone(),
                data_base64: data_base64.clone(),
                size: *size,
                error: error.clone(),
            });
        }

        ServerMessage::SessionHistory { .. } => {
            let mut ss_lock = conn_state.session_state.lock().unwrap();
            let session_id = ss_lock.as_mut().map(|s| {
                s.steered_message_ids.clear();
                s.cancelled_message_ids.clear();
                s.live_compactions.clear();
                s.session_id.clone()
            });
            if let Some(session_id) = session_id {
                events.push(CoreEvent::SessionReloaded {
                    daemon: d,
                    session_id,
                });
            }
        }

        ServerMessage::SessionHistoryPage {
            session_id,
            replace,
            ..
        } => {
            let attached = conn_state
                .client_state
                .lock()
                .unwrap()
                .attached_session
                .clone();
            if attached.as_deref() == Some(session_id) {
                if *replace {
                    let mut ss_lock = conn_state.session_state.lock().unwrap();
                    if let Some(ss) = ss_lock.as_mut().filter(|s| s.session_id == *session_id) {
                        ss.steered_message_ids.clear();
                        ss.cancelled_message_ids.clear();
                        ss.live_compactions.clear();
                    }
                }
                events.push(if *replace {
                    CoreEvent::SessionReloaded {
                        daemon: d,
                        session_id: session_id.clone(),
                    }
                } else {
                    CoreEvent::HistoryExtended {
                        daemon: d,
                        session_id: session_id.clone(),
                    }
                });
            }
        }

        ServerMessage::SessionActivityChanged {
            session_id,
            activity,
            cancelled,
        } => {
            if *activity != mew_protocol::SessionState::Running && *cancelled {
                let target_id = {
                    let client = conn_state.client_state.lock().unwrap();
                    client.session(session_id).and_then(|session| {
                        let turn_start = session
                            .messages
                            .iter()
                            .rposition(|msg| {
                                msg.role == mew_message::Role::User
                                    && msg.parts.iter().any(|part| match part {
                                        mew_message::Part::Text(t) => !t.text.trim().is_empty(),
                                        _ => false,
                                    })
                            })
                            .map_or(0, |idx| idx + 1);
                        session.messages[turn_start..]
                            .iter()
                            .rev()
                            .find(|msg| msg.role == mew_message::Role::Assistant)
                            .map(|msg| msg.id.to_string())
                    })
                };
                if let Some(msg_id) = target_id {
                    let mut ss_lock = conn_state.session_state.lock().unwrap();
                    if let Some(ss) = ss_lock.as_mut().filter(|s| s.session_id == *session_id) {
                        ss.cancelled_message_ids.insert(msg_id);
                    }
                }
            }
            events.push(CoreEvent::SessionActivityChanged {
                daemon: d,
                session_id: session_id.clone(),
                running: *activity == mew_protocol::SessionState::Running,
                cancelled: *cancelled,
            });
        }

        ServerMessage::Provider { event } => {
            let mut ss_lock = conn_state.session_state.lock().unwrap();
            if let Some(ss) = ss_lock.as_mut() {
                match event {
                    ProviderEventWire::PartStart {
                        part: Part::Text(tp),
                    } => {
                        events.push(CoreEvent::TextDelta {
                            daemon: d,
                            session_id: ss.session_id.clone(),
                            part_id: tp.base.id.to_string(),
                            delta: tp.text.clone(),
                        });
                    }
                    ProviderEventWire::PartDelta { part_id, delta, .. } => {
                        let is_text = ss.shared.messages.iter().rev().find_map(|msg| {
                            msg.parts.iter().find_map(|part| match part {
                                Part::Text(tp) if tp.base.id == *part_id => Some(true),
                                Part::Reasoning(rp) if rp.base.id == *part_id => Some(false),
                                Part::ToolCall(tc) if tc.base.id == *part_id => Some(false),
                                _ => None,
                            })
                        });
                        if is_text == Some(true) {
                            events.push(CoreEvent::TextDelta {
                                daemon: d,
                                session_id: ss.session_id.clone(),
                                part_id: part_id.to_string(),
                                delta: delta.clone(),
                            });
                        }
                    }
                    ProviderEventWire::PartEnd { part_id } => {
                        events.push(CoreEvent::PartUpdated {
                            daemon: d,
                            session_id: ss.session_id.clone(),
                            part_id: part_id.to_string(),
                            part_kind: "text".into(),
                            state: Some("completed".into()),
                        });
                    }
                    ProviderEventWire::MessageEnd {
                        usage,
                        cost,
                        finish,
                        ..
                    } => {
                        let failed = *finish == mew_message::Finish::Error;
                        let manifest = ss.last_manifest.take();
                        events.push(CoreEvent::ProviderMessageEnded {
                            daemon: d,
                            session_id: ss.session_id.clone(),
                            input_tokens: usage.input as u64,
                            output_tokens: usage.output as u64,
                            cost: *cost,
                            failed,
                            manifest,
                        });
                    }
                    ProviderEventWire::RetryWait {
                        attempt,
                        max_attempts,
                        delay_secs,
                        reason,
                    } => {
                        events.push(CoreEvent::RetryWait {
                            daemon: d,
                            session_id: ss.session_id.clone(),
                            attempt: *attempt,
                            max_attempts: *max_attempts,
                            delay_secs: *delay_secs,
                            reason: reason.clone(),
                        });
                    }
                    _ => {}
                }
            }
        }

        ServerMessage::PartUpdated { part_id, part } => {
            // Authoritative replacement (spec note #10).
            let mut ss_lock = conn_state.session_state.lock().unwrap();
            if let Some(ss) = ss_lock.as_mut() {
                let pid = part_id.to_string();
                for msg in ss.messages.iter_mut() {
                    if let Some(p) = msg.parts.iter_mut().find(|p| p.id == pid) {
                        match part {
                            Part::Text(tp) => {
                                p.text = Some(tp.text.clone());
                                p.kind = state::PartKind::Text;
                            }
                            Part::ToolCall(tcp) => {
                                let (input_str, output, error, time_start, time_end) =
                                    state::tool_state_fields(&tcp.state);
                                p.tool_name = Some(tcp.tool_name.clone());
                                p.tool_state = Some(state::tool_state_name(&tcp.state).into());
                                p.tool_input = input_str;
                                p.tool_output = output;
                                p.tool_error = error;
                                p.tool_call_id = Some(tcp.call_id.clone());
                                p.tool_time_start = time_start;
                                p.tool_time_end = time_end;
                                p.kind = state::PartKind::ToolCall;
                            }
                            Part::Reasoning(rp) => {
                                p.text = Some(rp.text.clone());
                                p.kind = state::PartKind::Reasoning;
                            }
                            _ => {}
                        }
                        break;
                    }
                }
                events.push(CoreEvent::PartUpdated {
                    daemon: d,
                    session_id: ss.session_id.clone(),
                    part_id: pid,
                    part_kind: match part {
                        Part::Text(_) => "text",
                        Part::ToolCall(_) => "tool_call",
                        Part::Reasoning(_) => "reasoning",
                        _ => "other",
                    }
                    .into(),
                    state: None,
                });
            }
        }

        ServerMessage::UserMessage { text, steered, .. } => {
            if *steered {
                let steered_id = {
                    let client = conn_state.client_state.lock().unwrap();
                    client
                        .attached_session
                        .as_deref()
                        .and_then(|sid| client.session(sid))
                        .and_then(|session| {
                            session
                                .messages
                                .iter()
                                .rev()
                                .find(|msg| msg.role == mew_message::Role::User)
                                .map(|msg| msg.id.to_string())
                        })
                };
                if let Some(msg_id) = steered_id {
                    let mut ss_lock = conn_state.session_state.lock().unwrap();
                    if let Some(ss) = ss_lock.as_mut() {
                        ss.steered_message_ids.insert(msg_id);
                    }
                }
            }
            // Dedup: daemon echoes our prompt back (spec note #9).
            if let Some(ref last) = last_sent_prompt {
                if last == text {
                    *last_sent_prompt = None;
                    sync_mobile_session_from_client_state(conn_state);
                    return events; // Drop the echo.
                }
            }
            let mut ss_lock = conn_state.session_state.lock().unwrap();
            if let Some(ss) = ss_lock.as_mut() {
                ss.messages.push(state::ChatMessage {
                    id: ulid::Ulid::new().to_string(),
                    role: "user".into(),
                    parts: vec![state::MessagePart {
                        id: ulid::Ulid::new().to_string(),
                        kind: state::PartKind::Text,
                        text: Some(text.clone()),
                        tool_name: None,
                        tool_state: None,
                        tool_input: None,
                        tool_output: None,
                        tool_error: None,
                        tool_call_id: None,
                        tool_time_start: None,
                        tool_time_end: None,
                        tool_sensitivity: None,
                        compaction_removed: None,
                        file_name: None,
                        file_mime: None,
                        file_url: None,
                        artifact_id: None,
                        artifact_url: None,
                        artifact_mode: None,
                        artifact_height: None,
                        nested_calls: Vec::new(),
                    }],
                    assistant_meta: None,
                    steered: *steered,
                    cancelled: false,
                });
            }
        }

        ServerMessage::PermissionRequest {
            request_id,
            tool_name,
            input,
        } => {
            let input_str = serde_json::to_string_pretty(input).unwrap_or_default();
            let ss_lock = conn_state.session_state.lock().unwrap();
            let session_id = ss_lock
                .as_ref()
                .map(|s| s.session_id.clone())
                .unwrap_or_default();
            events.push(CoreEvent::PermissionRequested {
                daemon: d,
                session_id,
                request_id: request_id.clone(),
                tool_name: tool_name.clone(),
                input: input_str,
            });
        }

        ServerMessage::AskUserRequest {
            request_id,
            call_id,
            questions,
            subagent,
        } => {
            let ss_lock = conn_state.session_state.lock().unwrap();
            let session_id = ss_lock
                .as_ref()
                .map(|s| s.session_id.clone())
                .unwrap_or_default();
            events.push(CoreEvent::AskUserRequested {
                subagent: subagent.as_ref().map(Into::into),
                daemon: d,
                session_id,
                request_id: request_id.clone(),
                call_id: call_id.clone(),
                questions: questions.iter().map(|q| q.prompt.clone()).collect(),
            });
        }

        ServerMessage::GoalProposed {
            request_id,
            call_id,
            objective,
        } => {
            let ss_lock = conn_state.session_state.lock().unwrap();
            let session_id = ss_lock
                .as_ref()
                .map(|s| s.session_id.clone())
                .unwrap_or_default();
            events.push(CoreEvent::GoalProposed {
                daemon: d,
                session_id,
                request_id: request_id.clone(),
                call_id: call_id.clone(),
                objective: objective.clone(),
            });
        }

        ServerMessage::RequestResolved { request_id } => {
            events.push(CoreEvent::RequestResolved {
                daemon: d,
                request_id: request_id.clone(),
            });
        }

        ServerMessage::SessionAlert {
            session_id,
            title,
            kind,
            detail,
        } => {
            events.push(CoreEvent::Alert {
                daemon: d,
                session_id: session_id.clone(),
                kind: format!("{:?}", kind).to_lowercase(),
                title: title.clone(),
                detail: detail.clone(),
            });
        }

        ServerMessage::SessionAttentionChanged {
            session_id,
            pending_permissions,
            pending_questions,
        } => {
            let mut ss_lock = conn_state.session_state.lock().unwrap();
            if let Some(ss) = ss_lock.as_mut().filter(|ss| ss.session_id == *session_id) {
                ss.pending_permissions = *pending_permissions;
                ss.pending_questions = *pending_questions;
            }
            events.push(CoreEvent::AttentionChanged {
                daemon: d,
                session_id: session_id.clone(),
                pending_permissions: *pending_permissions,
                pending_questions: *pending_questions,
            });
        }

        ServerMessage::AutomationSettings {
            auto_title_enabled,
            auto_summary_enabled,
            ..
        } => {
            let settings = AutomationSettings {
                auto_title_enabled: *auto_title_enabled,
                auto_summary_enabled: *auto_summary_enabled,
            };
            *conn_state.automation_settings.lock().unwrap() = Some(settings);
            events.push(CoreEvent::AutomationSettings {
                daemon: d,
                settings,
            });
        }
        ServerMessage::AutoSummaryChanged { enabled } => {
            if let Some(settings) = conn_state.automation_settings.lock().unwrap().as_mut() {
                settings.auto_summary_enabled = *enabled;
            }
            events.push(CoreEvent::AutoSummaryChanged {
                daemon: d,
                enabled: *enabled,
            });
        }

        ServerMessage::DaemonSettings {
            request_id,
            defaults,
            devices,
            ..
        } => {
            events.push(CoreEvent::DaemonManagementSettings {
                daemon: d,
                request_id: request_id.clone(),
                settings: events::DaemonManagementSettings {
                    defaults: defaults.as_ref().map(|policy| events::NewChatDefaults {
                        model: policy.model.clone(),
                        provider: policy.provider.clone(),
                        persona: policy.persona.clone(),
                        thinking_variant: policy.thinking_variant.clone(),
                        permission_mode: policy.permission_mode.clone(),
                    }),
                    devices: devices.as_ref().map(|devices| {
                        devices
                            .iter()
                            .map(|device| events::PairedDevice {
                                id: device.id.clone(),
                                name: device.name.clone(),
                                node_id: device.node_id.clone(),
                                scope: device.scope.map(|scope| {
                                    match scope {
                                        mew_protocol::RemoteScope::Observe => "observe",
                                        mew_protocol::RemoteScope::Collaborate => "collaborate",
                                        mew_protocol::RemoteScope::Control => "control",
                                    }
                                    .to_owned()
                                }),
                                paired_at: device.paired_at,
                            })
                            .collect()
                    }),
                },
            });
        }
        ServerMessage::DaemonSettingsFailed {
            request_id,
            message,
        } => {
            events.push(CoreEvent::DaemonManagementFailed {
                daemon: d,
                request_id: request_id.clone(),
                message: message.clone(),
            });
        }
        ServerMessage::PairingInvite { .. } => {}

        ServerMessage::ModelList { models } => {
            let summaries = models
                .iter()
                .map(|m| events::ModelSummary {
                    id: m.id.clone(),
                    provider: m.provider.clone(),
                    model: m.model.clone(),
                    display_name: m.display_name.clone(),
                    description: m.description.clone(),
                    context_window: m.context_window,
                    thinking_variants: m.thinking_variants.iter().map(|v| v.name.clone()).collect(),
                })
                .collect();
            // Store models in shared state for snapshot.
            *conn_state.models.lock().unwrap() = models
                .iter()
                .map(|m| state::ModelInfo {
                    id: m.id.clone(),
                    provider: m.provider.clone(),
                    model: m.model.clone(),
                    display_name: m.display_name.clone(),
                    context_window: m.context_window,
                    thinking_variants: m.thinking_variants.iter().map(|v| v.name.clone()).collect(),
                })
                .collect();
            events.push(CoreEvent::ModelList {
                daemon: d,
                models: summaries,
            });
        }

        ServerMessage::MentionCandidates { skills, subagents } => {
            events.push(CoreEvent::MentionCandidates {
                daemon: d,
                skills: skills
                    .iter()
                    .map(|c| events::MentionCandidate {
                        name: c.name.clone(),
                        description: c.description.clone(),
                    })
                    .collect(),
                subagents: subagents
                    .iter()
                    .map(|c| events::MentionCandidate {
                        name: c.name.clone(),
                        description: c.description.clone(),
                    })
                    .collect(),
            });
        }

        ServerMessage::SlashResult { text } => {
            let session_id = conn_state
                .session_state
                .lock()
                .unwrap()
                .as_ref()
                .map(|s| s.session_id.clone())
                .unwrap_or_default();
            events.push(CoreEvent::SlashResult {
                daemon: d,
                session_id,
                text: text.clone(),
            });
        }

        ServerMessage::SessionCleared => {
            let mut ss_lock = conn_state.session_state.lock().unwrap();
            if let Some(ss) = ss_lock.as_mut() {
                ss.messages.clear();
                ss.steered_message_ids.clear();
                ss.cancelled_message_ids.clear();
                ss.live_compactions.clear();
            }
        }

        ServerMessage::SessionTitleChanged { session_id, title } => {
            *conn_state.session_title.lock().unwrap() = Some(title.clone());
            // SessionList doesn't carry titles per-session in real-time,
            // so this event is the authority for the attached session.
            let _ = session_id; // available if needed for multi-session later
        }

        ServerMessage::TodosUpdated { todos } => {
            let session_id = conn_state
                .session_state
                .lock()
                .unwrap()
                .as_ref()
                .map(|s| s.session_id.clone())
                .unwrap_or_default();

            // Map protocol Todo → mobile-core TodoItem (usize → u64).
            let todo_items: Vec<events::TodoItem> = todos
                .iter()
                .map(|t| events::TodoItem {
                    id: t.id as u64,
                    content: t.content.clone(),
                    status: t.status.clone(),
                    depends_on: t.depends_on.iter().map(|&d| d as u64).collect(),
                })
                .collect();

            // Store in SessionState.
            if let Some(ss) = conn_state.session_state.lock().unwrap().as_mut() {
                ss.todos = todo_items.clone();
            }

            events.push(CoreEvent::TodosUpdated {
                daemon: d,
                session_id,
                todos: todo_items,
            });
        }

        // Pass through events that need permission handling but no state assembly.
        ServerMessage::WorkspacePermissionRequest { request_id, path } => {
            let ss_lock = conn_state.session_state.lock().unwrap();
            let session_id = ss_lock
                .as_ref()
                .map(|s| s.session_id.clone())
                .unwrap_or_default();
            events.push(CoreEvent::PermissionRequested {
                daemon: d,
                session_id,
                request_id: request_id.clone(),
                tool_name: "workspace_escape".into(),
                input: path.clone(),
            });
        }

        ServerMessage::SubagentPermissionRequest {
            request_id,
            tool_name,
            input,
            ..
        } => {
            let ss_lock = conn_state.session_state.lock().unwrap();
            let session_id = ss_lock
                .as_ref()
                .map(|s| s.session_id.clone())
                .unwrap_or_default();
            let input_str = serde_json::to_string_pretty(input).unwrap_or_default();
            events.push(CoreEvent::PermissionRequested {
                daemon: d,
                session_id,
                request_id: request_id.clone(),
                tool_name: format!("subagent:{tool_name}"),
                input: input_str,
            });
        }

        ServerMessage::PermissionModeChanged { mode } => {
            *conn_state.permission_mode.lock().unwrap() = Some(mode.clone());
            if let Some(ss) = conn_state.session_state.lock().unwrap().as_mut() {
                ss.permission_mode = Some(mode.clone());
            }
            events.push(CoreEvent::PermissionModeChanged {
                daemon: d,
                mode: mode.clone(),
            });
        }

        ServerMessage::ModelSwitched { provider, model } => {
            *conn_state.current_model.lock().unwrap() = Some(model.clone());
            *conn_state.current_provider.lock().unwrap() = Some(provider.clone());
            events.push(CoreEvent::ModelSwitched {
                daemon: d,
                provider: provider.clone(),
                model: model.clone(),
            });
        }

        ServerMessage::ThinkingVariantChanged { variant } => {
            *conn_state.thinking_variant.lock().unwrap() = variant.clone();
            if let Some(ss) = conn_state.session_state.lock().unwrap().as_mut() {
                ss.thinking_variant = variant.clone();
            }
            events.push(CoreEvent::ThinkingVariantChanged {
                daemon: d,
                variant: variant.clone(),
            });
        }

        ServerMessage::SessionDiff {
            session_id,
            request_id,
            files,
        } => {
            use events::{ReviewFile, ReviewFileStatus, ReviewHunk, ReviewLine, ReviewLineKind};
            let files = files
                .iter()
                .map(|file| ReviewFile {
                    path: file.path.clone(),
                    old_path: file.old_path.clone(),
                    status: match file.status {
                        mew_diff::FileStatus::Added => ReviewFileStatus::Added,
                        mew_diff::FileStatus::Modified => ReviewFileStatus::Modified,
                        mew_diff::FileStatus::Deleted => ReviewFileStatus::Deleted,
                        mew_diff::FileStatus::Renamed => ReviewFileStatus::Renamed,
                        mew_diff::FileStatus::Unchanged => ReviewFileStatus::Unchanged,
                        mew_diff::FileStatus::Binary => ReviewFileStatus::Binary,
                    },
                    hunks: file
                        .hunks
                        .iter()
                        .map(|hunk| ReviewHunk {
                            old_start: hunk.old_start as u64,
                            old_count: hunk.old_count as u64,
                            new_start: hunk.new_start as u64,
                            new_count: hunk.new_count as u64,
                            lines: hunk
                                .lines
                                .iter()
                                .map(|line| ReviewLine {
                                    kind: match line.kind {
                                        mew_diff::LineKind::Context => ReviewLineKind::Context,
                                        mew_diff::LineKind::Addition => ReviewLineKind::Addition,
                                        mew_diff::LineKind::Deletion => ReviewLineKind::Deletion,
                                    },
                                    old_line: line.old_line.map(|line| line as u64),
                                    new_line: line.new_line.map(|line| line as u64),
                                    text: line.text.clone(),
                                })
                                .collect(),
                        })
                        .collect(),
                    added: file.added as u64,
                    removed: file.removed as u64,
                })
                .collect();
            events.push(CoreEvent::ReviewLoaded {
                daemon: d,
                session_id: session_id.clone(),
                request_id: request_id.clone(),
                files,
            });
        }
        ServerMessage::SessionDiffError {
            session_id,
            request_id,
            message,
        } => {
            events.push(CoreEvent::ReviewFailed {
                daemon: d,
                session_id: session_id.clone(),
                request_id: request_id.clone(),
                message: message.clone(),
            });
        }

        // Explicit arms for unhandled variants — no silent catch-all.
        // New ServerMessage variants will cause a compile error here,
        // forcing a decision about how to handle them.
        ServerMessage::SessionOperationFailed { .. }
        | ServerMessage::SessionDeletionResult { .. }
        | ServerMessage::SubagentMessageReceipt { .. } => {}
        ServerMessage::Error { message } => {
            events.push(CoreEvent::Alert {
                daemon: d.clone(),
                session_id: conn_state
                    .client_state
                    .lock()
                    .unwrap()
                    .attached_session
                    .clone()
                    .unwrap_or_default(),
                kind: "error".into(),
                title: "Error".into(),
                detail: Some(message.clone()),
            });
        }
        ServerMessage::ErrorEvent { message } => {
            events.push(CoreEvent::Alert {
                daemon: d.clone(),
                session_id: conn_state
                    .client_state
                    .lock()
                    .unwrap()
                    .attached_session
                    .clone()
                    .unwrap_or_default(),
                kind: "error".into(),
                title: "Error".into(),
                detail: Some(message.clone()),
            });
        }

        ServerMessage::PersonaList { personas } => {
            let mapped: Vec<crate::events::PersonaInfo> = personas
                .iter()
                .map(|p| crate::events::PersonaInfo {
                    name: p.name.clone(),
                    description: p.description.clone(),
                    color: p.color.clone(),
                    active: p.active,
                })
                .collect();
            *conn_state.available_personas.lock().unwrap() = mapped.clone();
            // Sync current_persona from the server's active flag — the
            // daemon knows which persona is active, and PersonaList may
            // arrive before any PersonaSwitched event.
            let active_persona = mapped.iter().find(|p| p.active).map(|p| p.name.clone());
            *conn_state.current_persona.lock().unwrap() = active_persona.clone();
            if let Some(ss) = conn_state.session_state.lock().unwrap().as_mut() {
                ss.available_personas = mapped.clone();
                ss.current_persona = active_persona;
            }
            events.push(CoreEvent::PersonaList {
                daemon: d.clone(),
                personas: mapped,
            });
        }

        ServerMessage::PersonaSwitched { name } => {
            *conn_state.current_persona.lock().unwrap() = Some(name.clone());
            if let Some(ss) = conn_state.session_state.lock().unwrap().as_mut() {
                ss.current_persona = Some(name.clone());
            }
            events.push(CoreEvent::PersonaSwitched {
                daemon: d.clone(),
                name: name.clone(),
            });
        }

        ServerMessage::SubagentHistory {
            session_id,
            child_session_id,
            request_id,
            messages,
            error,
        } => {
            events.push(CoreEvent::WorkerHistoryLoaded {
                daemon: d,
                session_id: session_id.clone(),
                child_session_id: child_session_id.clone(),
                request_id: request_id.clone(),
                messages: messages
                    .iter()
                    .filter_map(state::to_mobile_message)
                    .collect(),
                error: error.clone(),
            });
        }
        ServerMessage::JobOutput {
            session_id,
            job_id,
            request_id,
            offset,
            next_offset,
            output,
            done,
            incomplete,
        } => {
            events.push(CoreEvent::JobOutputLoaded {
                daemon: d,
                session_id: session_id.clone(),
                job_id: job_id.clone(),
                request_id: request_id.clone(),
                offset: *offset,
                next_offset: *next_offset,
                output: output.clone(),
                done: *done,
                incomplete: *incomplete,
            });
        }
        ServerMessage::JobOutputError {
            session_id,
            job_id,
            request_id,
            message,
        } => {
            events.push(CoreEvent::JobOutputFailed {
                daemon: d,
                session_id: session_id.clone(),
                job_id: job_id.clone(),
                request_id: request_id.clone(),
                message: message.clone(),
            });
        }

        // These variants are not yet translated to CoreEvent — they are
        // intentionally no-ops for now. Adding a new ServerMessage variant
        // here forces a compile-time decision.
        ServerMessage::SubagentEnd {
            parent_call_id,
            child_session_id,
            outcome,
            manifests,
        } => {
            let outcome_str = match outcome {
                mew_protocol::SubagentOutcome::Completed => "completed",
                mew_protocol::SubagentOutcome::Cancelled => "cancelled",
                mew_protocol::SubagentOutcome::Failed { .. } => "failed",
            };
            let mobile_manifests = manifests
                .iter()
                .map(crate::state::to_mobile_manifest)
                .collect();
            events.push(CoreEvent::SubagentEnd {
                daemon: d,
                parent_call_id: parent_call_id.clone(),
                child_session_id: child_session_id.clone(),
                outcome: outcome_str.to_string(),
                manifests: mobile_manifests,
            });
        }
        ServerMessage::GroupList { groups } | ServerMessage::GroupsChanged { groups } => {
            events.push(CoreEvent::GroupsUpdated {
                daemon: daemon_id.to_string(),
                groups: groups
                    .iter()
                    .map(|g| crate::events::GroupInfo {
                        id: g.id.clone(),
                        name: g.name.clone(),
                        color: g.color.clone(),
                        order: g.order,
                    })
                    .collect(),
            });
        }
        ServerMessage::SessionMetaChanged {
            session_id,
            archived,
            pinned,
            group_id,
        } => {
            events.push(CoreEvent::SessionMetaChanged {
                daemon: daemon_id.to_string(),
                session_id: session_id.clone(),
                archived: *archived,
                pinned: *pinned,
                group_id: group_id.clone(),
            });
        }
        ServerMessage::NestedToolStart {
            parent_call_id,
            call_id,
            tool_name,
            input,
        } => {
            let sid = conn_state
                .client_state
                .lock()
                .unwrap()
                .attached_session
                .clone()
                .unwrap_or_default();
            events.push(CoreEvent::NestedToolStarted {
                daemon: daemon_id.to_string(),
                session_id: sid,
                parent_call_id: parent_call_id.clone(),
                call_id: call_id.clone(),
                tool_name: tool_name.clone(),
                input: serde_json::to_string(input).unwrap_or_else(|_| "{}".into()),
            });
        }
        ServerMessage::NestedToolEnd {
            parent_call_id,
            call_id,
            success,
            error,
            output_bytes,
        } => {
            let sid = conn_state
                .client_state
                .lock()
                .unwrap()
                .attached_session
                .clone()
                .unwrap_or_default();
            events.push(CoreEvent::NestedToolEnded {
                daemon: daemon_id.to_string(),
                session_id: sid,
                parent_call_id: parent_call_id.clone(),
                call_id: call_id.clone(),
                success: *success,
                error: error.clone(),
                output_bytes: output_bytes.map(|n| n as u64),
            });
        }
        ServerMessage::FlaggedFilesChanged { session_id, files } => {
            events.push(CoreEvent::FlaggedFilesUpdated {
                daemon: daemon_id.to_string(),
                session_id: session_id.clone(),
                files: files
                    .iter()
                    .map(|f| crate::events::FlaggedFileInfo {
                        path: f.path.clone(),
                        reason: f.reason.clone(),
                    })
                    .collect(),
            });
        }
        ServerMessage::TerminalOpened {
            terminal_id,
            cwd,
            rows,
            cols,
        } => {
            events.push(CoreEvent::TerminalOpened {
                daemon: daemon_id.to_string(),
                terminal_id: terminal_id.clone(),
                cwd: cwd.clone(),
                rows: *rows,
                cols: *cols,
            });
        }
        ServerMessage::TerminalOutput {
            terminal_id,
            bytes,
            data_base64,
        } => {
            let decoded = mew_protocol::decode_terminal_bytes(bytes, data_base64.as_deref());
            events.push(CoreEvent::TerminalOutput {
                daemon: daemon_id.to_string(),
                terminal_id: terminal_id.clone(),
                bytes: decoded,
            });
        }
        ServerMessage::TerminalList { terminals } => {
            events.push(CoreEvent::TerminalList {
                daemon: daemon_id.to_string(),
                terminals: terminals
                    .iter()
                    .map(|t| crate::events::TerminalSummary {
                        terminal_id: t.terminal_id.clone(),
                        cwd: t.cwd.clone(),
                        rows: t.rows,
                        cols: t.cols,
                        alive: t.alive,
                        exit_status: t.exit_status.clone(),
                    })
                    .collect(),
            });
        }
        ServerMessage::TerminalExited {
            terminal_id,
            status,
        } => {
            events.push(CoreEvent::TerminalExited {
                daemon: daemon_id.to_string(),
                terminal_id: terminal_id.clone(),
                status: status.clone(),
            });
        }
        ServerMessage::TerminalError {
            terminal_id,
            message,
        } => {
            events.push(CoreEvent::TerminalError {
                daemon: daemon_id.to_string(),
                terminal_id: terminal_id.clone(),
                message: message.clone(),
            });
        }
        ServerMessage::ToolStart { call_id }
        | ServerMessage::ToolProgress { call_id, .. }
        | ServerMessage::ToolEnd { call_id, .. } => {
            let state = match msg {
                ServerMessage::ToolEnd { success, .. } => {
                    if *success {
                        "completed"
                    } else {
                        "error"
                    }
                }
                _ => "running",
            };
            let target = {
                let client = conn_state.client_state.lock().unwrap();
                client.attached_session.clone().and_then(|session_id| {
                    let part_id = client.session(&session_id).and_then(|session| {
                        session.messages.iter().rev().find_map(|msg| {
                            msg.parts.iter().find_map(|part| match part {
                                Part::ToolCall(tc) if tc.call_id == *call_id => {
                                    Some(tc.base.id.to_string())
                                }
                                _ => None,
                            })
                        })
                    })?;
                    Some((session_id, part_id))
                })
            };
            if let Some((session_id, part_id)) = target {
                events.push(CoreEvent::PartUpdated {
                    daemon: d,
                    session_id,
                    part_id,
                    part_kind: "tool_call".into(),
                    state: Some(state.into()),
                });
            }
        }
        ServerMessage::SubagentStart { .. }
        | ServerMessage::SubagentStatus { .. }
        | ServerMessage::JobUpdate { .. }
        | ServerMessage::SessionActivitySnapshot { .. }
        | ServerMessage::ClientAttached { .. }
        | ServerMessage::ClientDetached { .. }
        | ServerMessage::SessionSummaryChanged { .. }
        | ServerMessage::SessionStatsChanged { .. }
        | ServerMessage::SessionUsageChanged { .. }
        | ServerMessage::DirListingError { .. }
        | ServerMessage::FilesystemDirListing { .. }
        | ServerMessage::GitStatusResult { .. }
        | ServerMessage::GitStatusError { .. }
        | ServerMessage::TodoUpdated { .. }
        | ServerMessage::TodoUpdateError { .. }
        | ServerMessage::BrowserPageRegistration { .. }
        | ServerMessage::FsChanged { .. }
        | ServerMessage::SessionIndex { .. }
        | ServerMessage::RemoteReady { .. }
        | ServerMessage::BrowserSnapshot { .. }
        | ServerMessage::BrowserScreenshot { .. }
        | ServerMessage::BrowserState { .. }
        | ServerMessage::BrowserError { .. }
        | ServerMessage::AttachmentUploaded { .. }
        | ServerMessage::AttachmentData { .. }
        | ServerMessage::PromptReceipt { .. } => {}
        ServerMessage::ArtifactFile {
            request_id,
            mime,
            data_base64,
            error,
        } => {
            events.push(CoreEvent::ArtifactFileLoaded {
                daemon: daemon_id.to_string(),
                request_id: request_id.clone(),
                mime: mime.clone(),
                data_base64: data_base64.clone(),
                error: error.clone(),
            });
        }
        ServerMessage::SessionCompacting {
            session_id,
            active,
            removed,
            summary,
        } => {
            let removed_u32 = removed.map(|n| n as u32);
            if !*active && removed_u32.is_some_and(|n| n > 0) {
                let mut ss_lock = conn_state.session_state.lock().unwrap();
                if let Some(ss) = ss_lock.as_mut().filter(|s| s.session_id == *session_id) {
                    let after_id = ss.shared.messages.last().map(|msg| msg.id.to_string());
                    let compaction = state::ChatMessage {
                        id: ulid::Ulid::new().to_string(),
                        role: "system".into(),
                        parts: vec![state::MessagePart {
                            id: ulid::Ulid::new().to_string(),
                            kind: state::PartKind::Compaction,
                            text: summary.clone(),
                            tool_name: None,
                            tool_state: None,
                            tool_input: None,
                            tool_output: None,
                            tool_error: None,
                            tool_call_id: None,
                            tool_time_start: None,
                            tool_time_end: None,
                            tool_sensitivity: None,
                            compaction_removed: removed_u32,
                            file_name: None,
                            file_mime: None,
                            file_url: None,
                            artifact_id: None,
                            artifact_url: None,
                            artifact_mode: None,
                            artifact_height: None,
                            nested_calls: Vec::new(),
                        }],
                        assistant_meta: None,
                        steered: false,
                        cancelled: false,
                    };
                    ss.live_compactions.push((after_id, compaction));
                }
            }
            events.push(CoreEvent::SessionCompacting {
                daemon: d,
                session_id: session_id.clone(),
                active: *active,
                removed: removed_u32,
                summary: summary.clone(),
            });
        }
        ServerMessage::SessionQueueChanged { session_id, items } => {
            events.push(CoreEvent::QueueChanged {
                daemon: daemon_id.into(),
                session_id: session_id.clone(),
                items: items
                    .iter()
                    .map(|item| MobileQueuedMessage {
                        id: item.id.clone(),
                        text: item.text.clone(),
                        steer: item.mode == mew_protocol::QueueMode::Steer,
                    })
                    .collect(),
            });
        }
        ServerMessage::PluginCommands { .. }
        | ServerMessage::PluginCommandResult { .. }
        | ServerMessage::PluginPanels { .. }
        | ServerMessage::PluginPanelContent { .. }
        | ServerMessage::PluginPanelActionResult { .. }
        | ServerMessage::PluginPanelEvent { .. }
        | ServerMessage::PluginPanelOpen { .. }
        | ServerMessage::PluginPanelStatus { .. }
        | ServerMessage::ChildSessionStream { .. } => {}
    }

    if !matches!(msg, ServerMessage::Provider { .. }) {
        sync_mobile_session_from_client_state(conn_state);
    }
    let activity_session = match msg {
        ServerMessage::SessionActivitySnapshot { session_id, .. } => Some(session_id.clone()),
        ServerMessage::SubagentStart { .. }
        | ServerMessage::SubagentStatus { .. }
        | ServerMessage::SubagentEnd { .. }
        | ServerMessage::JobUpdate { .. } => conn_state
            .client_state
            .lock()
            .unwrap()
            .attached_session
            .clone(),
        _ => None,
    };
    if let Some(session_id) = activity_session {
        let client = conn_state.client_state.lock().unwrap();
        if let Some(session) = client.session(&session_id) {
            events.push(CoreEvent::ActivityUpdated {
                daemon: daemon_id.into(),
                session_id,
                subagents: session.subagents.iter().map(Into::into).collect(),
                jobs: session.jobs.iter().map(Into::into).collect(),
            });
        }
    }
    if matches!(msg, ServerMessage::SessionReady { .. }) {
        conn_state.confirmed_generation.store(
            conn_state.attachment_generation.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
    }
    events
}

fn sync_mobile_session_from_client_state(conn_state: &Arc<ConnState>) {
    let Some(session_id) = conn_state
        .client_state
        .lock()
        .unwrap()
        .attached_session
        .clone()
    else {
        return;
    };
    let shared = conn_state
        .client_state
        .lock()
        .unwrap()
        .session(&session_id)
        .cloned();
    let Some(shared) = shared else {
        return;
    };
    if let Some(session) = conn_state.session_state.lock().unwrap().as_mut() {
        session.shared = shared;
        session.sync_from_shared();
    }
}

/// Simple jitter for backoff — uses process time as entropy.
/// Not cryptographically secure, but fine for connection retry timing.
fn rand_jitter() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    now.as_nanos() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn daemon_management_is_connection_scoped_and_defaults_require_the_exact_chat() {
        let (core, id, state, mut rx) = connected_core().await;
        assert!(!core.save_session_defaults(id.clone(), "other".into(), "wrong".into()));
        assert!(core.read_daemon_settings(id.clone(), "read".into()));
        assert!(core.reset_session_defaults(id.clone(), "reset".into()));
        assert!(core.revoke_device(id.clone(), "device".into(), "revoke".into()));
        let queued = (0..3).map(|_| rx.try_recv().unwrap()).collect::<Vec<_>>();
        assert!(queued.iter().all(|command| command.ready(&state)));
        state.connection_generation.fetch_add(1, Ordering::Relaxed);
        assert!(queued.iter().all(|command| !command.ready(&state)));
        state.client_state.lock().unwrap().connection =
            Some(mew_client_core::ConnectionStatus::Disconnected);
        assert!(!core.read_daemon_settings(id.clone(), "offline".into()));
        assert!(!core.reset_session_defaults(id.clone(), "offline".into()));
        assert!(!core.revoke_device(id, "device".into(), "offline".into()));
    }

    #[tokio::test]
    async fn defaults_commands_expire_when_the_attached_chat_changes() {
        let (core, id, state, mut rx) = connected_core().await;
        let session = state
            .client_state
            .lock()
            .unwrap()
            .attached_session
            .clone()
            .unwrap();
        assert!(core.save_session_defaults(id, session, "save".into()));
        let queued = rx.try_recv().unwrap();
        assert!(queued.ready(&state));
        state.attachment_generation.fetch_add(1, Ordering::Relaxed);
        assert!(!queued.ready(&state));
    }

    #[tokio::test]
    async fn defaults_commands_expire_when_the_connection_changes_even_if_the_chat_matches() {
        let (core, id, state, mut rx) = connected_core().await;
        let session = state
            .client_state
            .lock()
            .unwrap()
            .attached_session
            .clone()
            .unwrap();
        assert!(core.save_session_defaults(id, session, "save".into()));
        let queued = rx.try_recv().unwrap();
        assert!(queued.ready(&state));
        state.connection_generation.fetch_add(1, Ordering::Relaxed);
        assert!(!queued.ready(&state));
    }

    #[test]
    fn management_delivery_failures_never_become_chat_errors() {
        for message in [
            ClientMessage::ReadDaemonSettings {
                request_id: "read".into(),
            },
            ClientMessage::SaveSessionDefaults {
                session_id: "chat".into(),
                request_id: "save".into(),
            },
            ClientMessage::ResetSessionDefaults {
                request_id: "reset".into(),
            },
            ClientMessage::RevokeDevice {
                device_id: "phone".into(),
                request_id: "revoke".into(),
            },
        ] {
            let queued = QueuedCommand {
                message,
                session_id: Some("chat".into()),
                generation: None,
                connection_generation: None,
            };
            assert!(
                matches!(queued.delivery_failure("daemon", "Not sent", "Connection changed"),
                Some(CoreEvent::DaemonManagementFailed { daemon, message, .. }) if daemon == "daemon" && message == "Connection changed")
            );
        }
        let prompt = QueuedCommand {
            message: ClientMessage::Cancel,
            session_id: Some("chat".into()),
            generation: None,
            connection_generation: None,
        };
        assert!(
            matches!(prompt.delivery_failure("daemon", "Not sent", "Connection changed"),
            Some(CoreEvent::Alert { session_id, title, .. }) if session_id == "chat" && title == "Not sent")
        );
    }

    #[tokio::test]
    async fn unsupported_daemon_management_preserves_the_attached_chat() {
        let (core, id, state, mut outbound) = connected_core().await;
        assert!(core.prompt(id.clone(), "still sending".into()));
        let _prompt = outbound.recv().await.unwrap();
        let session_id = state
            .client_state
            .lock()
            .unwrap()
            .attached_session
            .clone()
            .unwrap();
        state.history_pending.store(true, Ordering::Relaxed);
        state.take_shared_events();
        for command in [
            "read_daemon_settings",
            "save_session_defaults",
            "reset_session_defaults",
            "revoke_device",
        ] {
            let message = format!("invalid message: unknown variant `{command}`, expected one of `ping`, `prompt` at line 1 column 30");
            let events = translate_message(
                &ServerMessage::Error { message },
                &state,
                &mut None,
                &id.node_id,
            );
            assert!(
                events.is_empty(),
                "Unsupported management must use the settings timeout, not chat alerts"
            );
            assert!(state
                .pending_submissions
                .lock()
                .unwrap()
                .contains_key(&session_id));
            assert!(state.history_pending.load(Ordering::Relaxed));
            assert!(state.take_shared_events().is_empty());
        }
        let events = translate_message(
            &ServerMessage::Error {
                message: "invalid message: unknown variant `prompt`".into(),
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(matches!(events.as_slice(), [CoreEvent::Alert { kind, .. }] if kind == "error"));
        assert!(!state
            .pending_submissions
            .lock()
            .unwrap()
            .contains_key(&session_id));
        core.endpoint.close().await;
    }

    #[test]
    fn daemon_settings_replies_retain_request_identity_and_unknown_values() {
        let state = Arc::new(ConnState::new());
        let events = translate_message(
            &ServerMessage::DaemonSettings {
                request_id: Some("read".into()),
                defaults: None,
                devices: None,
                automation: None,
                remote: None,
                web_search: None,
                router: None,
            },
            &state,
            &mut None,
            "remote",
        );
        assert!(
            matches!(&events[..], [CoreEvent::DaemonManagementSettings { daemon, request_id: Some(id), settings }] if daemon == "remote" && id == "read" && settings.defaults.is_none() && settings.devices.is_none())
        );
        let events = translate_message(
            &ServerMessage::DaemonSettingsFailed {
                request_id: "save".into(),
                message: "read only".into(),
            },
            &state,
            &mut None,
            "remote",
        );
        assert!(
            matches!(&events[..], [CoreEvent::DaemonManagementFailed { daemon, request_id, message }] if daemon == "remote" && request_id == "save" && message == "read only")
        );
    }

    #[test]
    fn summary_updates_do_not_invent_connection_title_settings() {
        let state = Arc::new(ConnState::new());
        let events = translate_message(
            &ServerMessage::AutoSummaryChanged { enabled: false },
            &state,
            &mut None,
            "daemon",
        );
        assert!(state.automation_settings.lock().unwrap().is_none());
        assert!(
            matches!(events.as_slice(), [CoreEvent::AutoSummaryChanged { daemon, enabled: false }] if daemon == "daemon")
        );
    }

    #[tokio::test]
    async fn automation_settings_use_confirmed_daemon_values_without_requiring_a_session() {
        let (core, id, state, mut rx) = connected_core().await;
        *state.requested_session.lock().unwrap() = None;
        state.client_state.lock().unwrap().attached_session = None;
        *state.session_state.lock().unwrap() = None;
        assert!(core
            .snapshot(id.clone())
            .unwrap()
            .automation_settings
            .is_none());
        assert!(core.read_automation_settings(id.clone()));
        assert!(core.set_auto_title(id.clone(), false));
        assert!(core.set_auto_summary(id.clone(), false));
        assert!(matches!(
            rx.try_recv().unwrap().message,
            ClientMessage::ReadAutomationSettings
        ));
        assert!(matches!(
            rx.try_recv().unwrap().message,
            ClientMessage::SetAutoTitle { enabled: false }
        ));
        assert!(matches!(
            rx.try_recv().unwrap().message,
            ClientMessage::SetAutoSummary { enabled: false }
        ));
        assert!(core
            .snapshot(id.clone())
            .unwrap()
            .automation_settings
            .is_none());

        let events = translate_message(
            &ServerMessage::AutomationSettings {
                auto_title_enabled: false,
                auto_summary_enabled: true,
                initialized: true,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(
            matches!(events.as_slice(), [CoreEvent::AutomationSettings { daemon, settings }]
            if daemon == &id.node_id && !settings.auto_title_enabled && settings.auto_summary_enabled)
        );
        let events = translate_message(
            &ServerMessage::AutoSummaryChanged { enabled: false },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(
            matches!(events.as_slice(), [CoreEvent::AutoSummaryChanged { daemon, enabled: false }] if daemon == &id.node_id)
        );
        let settings = core
            .snapshot(id.clone())
            .unwrap()
            .automation_settings
            .unwrap();
        assert!(!settings.auto_title_enabled);
        assert!(!settings.auto_summary_enabled);

        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Disconnected);
        assert!(core
            .snapshot(id.clone())
            .unwrap()
            .automation_settings
            .is_none());
        assert!(!core.read_automation_settings(id.clone()));
        assert!(!core.set_auto_title(id.clone(), true));
        assert!(!core.set_auto_summary(id, true));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn queued_automation_requests_expire_after_reconnect() {
        let (core, id, state, mut rx) = connected_core().await;
        assert!(core.read_automation_settings(id.clone()));
        assert!(core.set_auto_title(id.clone(), false));
        assert!(core.set_auto_summary(id.clone(), false));
        let queued: Vec<_> = (0..3).map(|_| rx.try_recv().unwrap()).collect();
        assert!(queued.iter().all(|command| command.ready(&state)));

        set_shared_connection_status(
            &state,
            mew_client_core::ConnectionStatus::Backoff {
                attempt: 0,
                error: "connection dropped".into(),
            },
        );
        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Connecting);
        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Connected);

        for command in queued {
            assert!(
                !command.ready(&state),
                "a request accepted by the previous connection must not be replayed: {:?}",
                command.message
            );
        }
        assert!(core.read_automation_settings(id.clone()));
        assert!(core.set_auto_title(id.clone(), true));
        assert!(core.set_auto_summary(id, true));
        for _ in 0..3 {
            assert!(rx.try_recv().unwrap().ready(&state));
        }
    }

    #[tokio::test]
    async fn queued_automation_requests_survive_session_attachment_changes() {
        let (core, id, state, mut rx) = connected_core().await;
        assert!(core.read_automation_settings(id.clone()));
        assert!(core.set_auto_title(id.clone(), false));
        assert!(core.set_auto_summary(id.clone(), false));
        let queued: Vec<_> = (0..3).map(|_| rx.try_recv().unwrap()).collect();

        core.attach(id, "next-session".into());

        assert!(queued.iter().all(|command| command.ready(&state)));
    }

    #[tokio::test]
    async fn tool_states_keep_stable_names_in_live_updates_and_history() {
        let (core, id, state, _rx) = connected_core().await;
        for status in ["pending", "running", "completed", "error"] {
            let mut message = history_message(1);
            message.role = mew_message::Role::Assistant;
            let part = Part::ToolCall(mew_message::ToolCallPart {
                base: mew_message::PartBase {
                    id: ulid::Ulid::new(),
                    message_id: message.id,
                    session_id: message.session_id,
                },
                tool_name: "shell".into(),
                call_id: "call".into(),
                raw_input: String::new(),
                state: serde_json::from_value(serde_json::json!({
                    "status": status,
                    "input": {"command": "private input"},
                    "output": "private output",
                    "error": "private error",
                    "time": {"start": 1, "end": 2}
                }))
                .unwrap(),
            });
            message.parts = vec![part.clone()];
            for wire in [
                ServerMessage::SessionHistoryPage {
                    session_id: "confirmed".into(),
                    messages: vec![message],
                    next_cursor: None,
                    replace: true,
                },
                ServerMessage::Provider {
                    event: ProviderEventWire::PartStart { part: part.clone() },
                },
                ServerMessage::PartUpdated {
                    part_id: part.id(),
                    part: part.clone(),
                },
            ] {
                translate_message(&wire, &state, &mut None, &id.node_id);
                let snapshot = core.snapshot(id.clone()).unwrap();
                let projected = snapshot.sessions[0]
                    .messages
                    .last()
                    .unwrap()
                    .parts
                    .last()
                    .unwrap();
                assert_eq!(projected.tool_state.as_deref(), Some(status));
                assert!(projected
                    .tool_input
                    .as_ref()
                    .unwrap()
                    .contains("private input"));
                if status == "completed" {
                    assert_eq!(projected.tool_output.as_deref(), Some("private output"));
                } else if status == "error" {
                    assert_eq!(projected.tool_error.as_deref(), Some("private error"));
                }
            }
        }
    }

    #[tokio::test]
    async fn activity_projection_recovers_workers_and_jobs_without_changing_the_chat() {
        let (core, id, state, _rx) = connected_core().await;
        let events = translate_message(
            &ServerMessage::SessionActivitySnapshot {
                session_id: "confirmed".into(),
                subagents: vec![mew_protocol::SubagentActivity {
                    task_id: "task".into(),
                    child_session_id: Some("child".into()),
                    name: "researcher".into(),
                    display_name: Some("Curie".into()),
                    status: "running".into(),
                    tool_name: None,
                }],
                jobs: vec![mew_protocol::JobActivity {
                    job_id: "job".into(),
                    command: "cargo test".into(),
                    state: "running".into(),
                }],
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(
            matches!(events.as_slice(), [CoreEvent::ActivityUpdated { daemon, session_id, subagents, jobs }]
            if daemon == &id.node_id && session_id == "confirmed" && subagents[0].display_name.as_deref() == Some("Curie") && jobs[0].command == "cargo test")
        );
        translate_message(
            &ServerMessage::SubagentStatus {
                parent_call_id: "task".into(),
                tool_name: "read".into(),
                message: "checking files".into(),
            },
            &state,
            &mut None,
            &id.node_id,
        );
        let snapshot = core.snapshot(id.clone()).unwrap();
        assert_eq!(snapshot.sessions[0].subagents[0].status, "checking files");
        assert_eq!(
            snapshot.sessions[0].subagents[0]
                .child_session_id
                .as_deref(),
            Some("child")
        );
        assert_eq!(snapshot.sessions[0].jobs[0].job_id, "job");
        translate_message(
            &ServerMessage::SubagentEnd {
                parent_call_id: "task".into(),
                child_session_id: "child".into(),
                outcome: mew_protocol::SubagentOutcome::Completed,
                manifests: vec![],
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(core.snapshot(id.clone()).unwrap().sessions[0]
            .subagents
            .is_empty());
        assert_eq!(
            core.snapshot(id).unwrap().attached_session.as_deref(),
            Some("confirmed")
        );
    }

    #[tokio::test]
    async fn worker_history_and_job_output_preserve_origin_and_errors() {
        let (core, id, state, _rx) = connected_core().await;
        let events = translate_message(
            &ServerMessage::SubagentHistory {
                session_id: "confirmed".into(),
                child_session_id: "child".into(),
                request_id: "read".into(),
                messages: vec![history_message(1)],
                error: None,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(
            matches!(events.as_slice(), [CoreEvent::WorkerHistoryLoaded { daemon, session_id, child_session_id, request_id, messages, error: None }]
            if daemon == &id.node_id && session_id == "confirmed" && child_session_id == "child" && request_id == "read" && messages[0].parts[0].text.as_deref() == Some("message 1"))
        );
        assert!(core.snapshot(id.clone()).unwrap().sessions[0]
            .messages
            .is_empty());
        let events = translate_message(
            &ServerMessage::JobOutput {
                session_id: "confirmed".into(),
                job_id: "job".into(),
                request_id: "read".into(),
                offset: 65_535,
                next_offset: 65_538,
                output: "猫".into(),
                done: true,
                incomplete: true,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(
            matches!(events.as_slice(), [CoreEvent::JobOutputLoaded { daemon, session_id, job_id, request_id, offset: 65_535, next_offset: 65_538, output, done: true, incomplete: true }]
            if daemon == &id.node_id && session_id == "confirmed" && job_id == "job" && request_id == "read" && output == "猫")
        );
        let events = translate_message(
            &ServerMessage::JobOutputError {
                session_id: "confirmed".into(),
                job_id: "job".into(),
                request_id: "read".into(),
                message: "unknown job".into(),
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(
            matches!(events.as_slice(), [CoreEvent::JobOutputFailed { message, .. }] if message == "unknown job")
        );
    }

    #[tokio::test]
    async fn worker_and_job_reads_require_the_confirmed_parent() {
        let (core, id, state, mut rx) = connected_core().await;
        assert!(!core.read_job_output(id.clone(), "other".into(), "job".into(), "wrong".into(), 0));
        assert!(!core.read_subagent_history(
            id.clone(),
            "other".into(),
            "child".into(),
            "wrong".into()
        ));
        assert!(rx.try_recv().is_err());
        assert!(core.read_job_output(
            id.clone(),
            "confirmed".into(),
            "job".into(),
            "output".into(),
            42
        ));
        assert!(core.read_subagent_history(
            id.clone(),
            "confirmed".into(),
            "child".into(),
            "history".into()
        ));
        let job = rx.try_recv().unwrap();
        let child = rx.try_recv().unwrap();
        assert!(matches!(
            job.message,
            ClientMessage::ReadJobOutput { offset: 42, .. }
        ));
        core.attach(id, "next".into());
        assert!(!job.ready(&state));
        assert!(!child.ready(&state));
    }

    fn history_message(number: u128) -> mew_message::Message {
        let message_id = ulid::Ulid::from(number + 100);
        mew_message::Message {
            id: message_id,
            session_id: ulid::Ulid::from(1),
            role: mew_message::Role::User,
            parts: vec![Part::Text(mew_message::TextPart {
                base: mew_message::PartBase {
                    id: ulid::Ulid::from(number + 200),
                    message_id,
                    session_id: ulid::Ulid::from(1),
                },
                text: format!("message {number}"),
                synthetic: false,
            })],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        }
    }

    #[tokio::test]
    async fn older_history_preserves_live_state_and_advances_the_cursor_once() {
        let (core, id, state, mut rx) = connected_core().await;
        translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: "confirmed".into(),
                messages: vec![history_message(3)],
                next_cursor: Some(2),
                replace: true,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert_eq!(
            core.snapshot(id.clone()).unwrap().sessions[0].history_before,
            Some(2)
        );
        translate_message(
            &ServerMessage::SessionActivityChanged {
                session_id: "confirmed".into(),
                activity: mew_protocol::SessionState::Running,
                cancelled: false,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(core.load_older_history(id.clone(), "confirmed".into()));
        assert!(!core.load_older_history(id.clone(), "confirmed".into()));
        let command = rx.try_recv().unwrap();
        assert!(
            matches!(command.message, ClientMessage::LoadSessionHistory { before: 2, limit, .. }
            if limit == mew_protocol::MOBILE_HISTORY_PAGE_LIMIT)
        );
        assert!(rx.try_recv().is_err());
        let page = ServerMessage::SessionHistoryPage {
            session_id: "confirmed".into(),
            messages: vec![history_message(1), history_message(2)],
            next_cursor: None,
            replace: false,
        };
        let events = translate_message(&page, &state, &mut None, &id.node_id);
        assert!(
            matches!(events.as_slice(), [CoreEvent::HistoryExtended { daemon, session_id }]
            if daemon == &id.node_id && session_id == "confirmed")
        );
        let snapshot = core.snapshot(id.clone()).unwrap();
        let session = &snapshot.sessions[0];
        assert_eq!(
            session
                .messages
                .iter()
                .map(|message| message.parts[0].text.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["message 1", "message 2", "message 3"]
        );
        assert_eq!(session.history_before, None);
        assert!(session.running);
        assert!(!core.load_older_history(id.clone(), "confirmed".into()));
        assert!(translate_message(&page, &state, &mut None, &id.node_id).is_empty());
        assert_eq!(core.snapshot(id).unwrap().sessions[0].messages.len(), 3);
    }

    #[tokio::test]
    async fn older_history_rejects_unconfirmed_origins_and_recovers_after_send_failure() {
        let (core, id, state, mut rx) = connected_core().await;
        translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: "confirmed".into(),
                messages: vec![],
                next_cursor: Some(24),
                replace: true,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(!core.load_older_history(id.clone(), "other".into()));
        assert!(core.load_older_history(id.clone(), "confirmed".into()));
        let queued = rx.try_recv().unwrap();
        core.attach(id.clone(), "next".into());
        assert!(!queued.ready(&state));
        assert!(translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: "confirmed".into(),
                messages: vec![history_message(1)],
                next_cursor: None,
                replace: false,
            },
            &state,
            &mut None,
            &id.node_id
        )
        .is_empty());
        assert!(!core.load_older_history(id.clone(), "confirmed".into()));
        drop(rx);
        translate_message(
            &ServerMessage::SessionReady {
                session_id: "next".into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: "next".into(),
                messages: vec![],
                next_cursor: Some(24),
                replace: true,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(!core.load_older_history(id, "next".into()));
    }

    #[tokio::test]
    async fn a_duplicate_history_page_cannot_complete_the_next_page_request() {
        let (core, id, state, _rx) = connected_core().await;
        translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: "confirmed".into(),
                messages: vec![history_message(3)],
                next_cursor: Some(48),
                replace: true,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(core.load_older_history(id.clone(), "confirmed".into()));
        let page = ServerMessage::SessionHistoryPage {
            session_id: "confirmed".into(),
            messages: vec![history_message(2)],
            next_cursor: Some(24),
            replace: false,
        };
        translate_message(&page, &state, &mut None, &id.node_id);
        assert!(core.load_older_history(id.clone(), "confirmed".into()));
        assert!(translate_message(&page, &state, &mut None, &id.node_id).is_empty());
        assert!(!core.load_older_history(id.clone(), "confirmed".into()));
        translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: "confirmed".into(),
                messages: vec![history_message(1)],
                next_cursor: None,
                replace: false,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert_eq!(core.snapshot(id).unwrap().sessions[0].messages.len(), 3);
    }

    #[test]
    fn workspace_review_preserves_origin_and_line_details() {
        let message: ServerMessage = serde_json::from_value(serde_json::json!({
            "type": "session_diff",
            "session_id": "remote-session",
            "request_id": "review-1",
            "files": [{
                "path": "src/猫.rs", "old_path": "src/old.rs", "status": "Renamed",
                "added": 1, "removed": 1,
                "hunks": [{
                    "old_start": 7, "old_count": 2, "new_start": 7, "new_count": 2,
                    "lines": [
                        {"kind": "Context", "old_line": 7, "new_line": 7, "text": "context\n"},
                        {"kind": "Deletion", "old_line": 8, "new_line": null, "text": "old\n"},
                        {"kind": "Addition", "old_line": null, "new_line": 8, "text": "new\n"}
                    ]
                }]
            }]
        }))
        .unwrap();
        let events = translate_message(&message, &Arc::new(ConnState::new()), &mut None, "host");
        let [CoreEvent::ReviewLoaded {
            daemon,
            session_id,
            request_id,
            files,
        }] = events.as_slice()
        else {
            panic!("workspace review must reach the phone: {events:?}");
        };
        assert_eq!(
            (daemon.as_str(), session_id.as_str(), request_id.as_str()),
            ("host", "remote-session", "review-1")
        );
        let file = &files[0];
        assert_eq!(file.path, "src/猫.rs");
        assert_eq!(file.old_path.as_deref(), Some("src/old.rs"));
        assert_eq!(file.status, events::ReviewFileStatus::Renamed);
        assert_eq!((file.added, file.removed), (1, 1));
        let hunk = &file.hunks[0];
        assert_eq!(
            (
                hunk.old_start,
                hunk.old_count,
                hunk.new_start,
                hunk.new_count
            ),
            (7, 2, 7, 2)
        );
        assert_eq!(hunk.lines[0].kind, events::ReviewLineKind::Context);
        assert_eq!(hunk.lines[1].kind, events::ReviewLineKind::Deletion);
        assert_eq!(
            (hunk.lines[1].old_line, hunk.lines[1].new_line),
            (Some(8), None)
        );
        assert_eq!(hunk.lines[2].kind, events::ReviewLineKind::Addition);
        assert_eq!(
            (hunk.lines[2].old_line, hunk.lines[2].new_line),
            (None, Some(8))
        );
        assert_eq!(hunk.lines[2].text, "new\n");
    }

    #[test]
    fn workspace_review_reports_empty_results_binary_files_and_failures() {
        let conn = Arc::new(ConnState::new());
        for (files, expected_count) in [
            (serde_json::json!([]), 0),
            (
                serde_json::json!([{
                    "path": "image.png", "old_path": null, "status": "Binary", "added": 0, "removed": 0, "hunks": []
                }]),
                1,
            ),
        ] {
            let message: ServerMessage = serde_json::from_value(serde_json::json!({
                "type": "session_diff", "session_id": "session", "request_id": "read", "files": files
            })).unwrap();
            let events = translate_message(&message, &conn, &mut None, "host");
            let [CoreEvent::ReviewLoaded { files, .. }] = events.as_slice() else {
                panic!("{events:?}");
            };
            assert_eq!(files.len(), expected_count);
            if let Some(file) = files.first() {
                assert_eq!(file.status, events::ReviewFileStatus::Binary);
                assert!(file.hunks.is_empty());
            }
        }
        let events = translate_message(
            &ServerMessage::SessionDiffError {
                session_id: "session".into(),
                request_id: "read".into(),
                message: "not a git repository".into(),
            },
            &conn,
            &mut None,
            "host",
        );
        assert!(
            matches!(events.as_slice(), [CoreEvent::ReviewFailed { daemon, session_id, request_id, message }]
            if daemon == "host" && session_id == "session" && request_id == "read" && message == "not a git repository")
        );
    }

    #[tokio::test]
    async fn workspace_review_requires_the_confirmed_origin_and_expires_on_switch() {
        let (core, id, state, mut rx) = connected_core().await;
        assert!(!core.read_session_diff(id.clone(), "other".into(), "wrong".into()));
        assert!(rx.try_recv().is_err());
        assert!(core.read_session_diff(id.clone(), "confirmed".into(), "current".into()));
        let queued = rx.try_recv().unwrap();
        assert!(
            matches!(&queued.message, ClientMessage::ReadSessionDiff { session_id, request_id }
            if session_id == "confirmed" && request_id == "current")
        );
        assert!(queued.ready(&state));
        core.attach(id.clone(), "next".into());
        assert!(!queued.ready(&state));
        rx.try_recv().unwrap();
        assert!(!core.read_session_diff(id, "confirmed".into(), "stale".into()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn pending_action_frames_leave_attention_counts_authoritative() {
        let conn = Arc::new(ConnState::new());
        let daemon = "node-abc".to_owned();
        let mut prompt = None;
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        translate_message(
            &ServerMessage::SessionReady {
                session_id: id.into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        let permission = ServerMessage::PermissionRequest {
            request_id: "permission".into(),
            tool_name: "shell".into(),
            input: serde_json::json!({}),
        };
        translate_message(&permission, &conn, &mut prompt, &daemon);
        translate_message(&permission, &conn, &mut prompt, &daemon);
        for request in [
            ServerMessage::WorkspacePermissionRequest {
                request_id: "workspace".into(),
                path: "/project".into(),
            },
            ServerMessage::SubagentPermissionRequest {
                request_id: "subagent".into(),
                parent_call_id: "parent".into(),
                tool_name: "shell".into(),
                input: serde_json::json!({}),
            },
            ServerMessage::AskUserRequest {
                subagent: None,
                request_id: "ask".into(),
                call_id: "ask-call".into(),
                questions: vec![],
            },
            ServerMessage::GoalProposed {
                request_id: "goal".into(),
                call_id: "goal-call".into(),
                objective: "finish".into(),
            },
        ] {
            translate_message(&request, &conn, &mut prompt, &daemon);
            translate_message(&request, &conn, &mut prompt, &daemon);
        }
        assert_eq!(
            conn.session_state
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .pending_permissions,
            0
        );
        assert_eq!(
            conn.session_state
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .pending_questions,
            0
        );
        translate_message(
            &ServerMessage::SessionAttentionChanged {
                session_id: id.into(),
                pending_permissions: 1,
                pending_questions: 2,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        translate_message(
            &ServerMessage::SessionAttentionChanged {
                session_id: "other".into(),
                pending_permissions: 7,
                pending_questions: 8,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        translate_message(
            &ServerMessage::RequestResolved {
                request_id: "permission".into(),
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        let guard = conn.session_state.lock().unwrap();
        let session = guard.as_ref().unwrap();
        assert_eq!(session.pending_permissions, 1);
        assert_eq!(session.pending_questions, 2);
    }

    #[tokio::test]
    async fn session_creation_ignores_an_older_attach_acknowledgment_and_its_history() {
        let (core, id, state, mut outbound) = connected_core().await;
        core.attach(id.clone(), "previous".into());
        let attach = outbound.recv().await.unwrap();
        state.record_session_request(
            &attach.message,
            state.attachment_generation.load(Ordering::Relaxed),
        );
        core.new_session(id.clone(), None, false);
        let create = outbound.recv().await.unwrap();
        state.record_session_request(
            &create.message,
            state.attachment_generation.load(Ordering::Relaxed),
        );
        let ready = |session: &str| ServerMessage::SessionReady {
            session_id: session.into(),
            cwd: None,
            scratch: false,
            model: None,
            provider: None,
            permission_mode: None,
        };

        assert!(translate_message(&ready("previous"), &state, &mut None, &id.node_id).is_empty());
        assert!(translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: "previous".into(),
                messages: vec![history_message(1)],
                next_cursor: None,
                replace: true,
            },
            &state,
            &mut None,
            &id.node_id
        )
        .is_empty());
        assert!(translate_message(
            &ServerMessage::SessionHistory {
                messages: vec![history_message(2)]
            },
            &state,
            &mut None,
            &id.node_id
        )
        .is_empty());
        assert!(core.snapshot(id.clone()).unwrap().sessions[0]
            .messages
            .is_empty());

        let events = translate_message(&ready("created"), &state, &mut None, &id.node_id);
        assert!(
            matches!(events.first(), Some(CoreEvent::SessionCreated { daemon, session_id })
            if daemon == &id.node_id && session_id == "created")
        );
        assert_eq!(
            core.snapshot(id.clone())
                .unwrap()
                .attached_session
                .as_deref(),
            Some("created")
        );
        let history = translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: "created".into(),
                messages: vec![],
                next_cursor: None,
                replace: true,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(matches!(
            history.as_slice(),
            [CoreEvent::SessionReloaded { .. }]
        ));
        core.endpoint.close().await;
    }

    #[tokio::test]
    async fn only_typed_session_failures_consume_the_matching_sent_request() {
        let (core, id, state, mut outbound) = connected_core().await;
        core.attach(id.clone(), "missing".into());
        let attach = outbound.recv().await.unwrap();
        state.record_session_request(
            &attach.message,
            state.attachment_generation.load(Ordering::Relaxed),
        );
        let unrelated = translate_message(
            &ServerMessage::Error {
                message: "unknown settings command".into(),
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(matches!(unrelated.as_slice(), [CoreEvent::Alert { .. }]));

        let failure = translate_message(
            &ServerMessage::SessionOperationFailed {
                operation: mew_protocol::SessionOperation::Attach,
                session_id: Some("missing".into()),
                message: "session not found".into(),
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(
            matches!(failure.as_slice(), [CoreEvent::SessionAttachmentFailed { daemon, session_id, message }]
            if daemon == &id.node_id && session_id == "missing" && message == "session not found")
        );
        assert!(translate_message(
            &ServerMessage::Error {
                message: "session not found".into()
            },
            &state,
            &mut None,
            &id.node_id
        )
        .is_empty());
        assert!(core.prompt(id.clone(), "the previous chat is still usable".into()));
        assert!(matches!(
            outbound.recv().await.unwrap().message,
            ClientMessage::Prompt { .. }
        ));

        core.new_session(id.clone(), None, false);
        let create = outbound.recv().await.unwrap();
        state.record_session_request(
            &create.message,
            state.attachment_generation.load(Ordering::Relaxed),
        );
        let failed_create = translate_message(
            &ServerMessage::SessionOperationFailed {
                operation: mew_protocol::SessionOperation::Create,
                session_id: None,
                message: "workspace is unavailable".into(),
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(
            matches!(failed_create.as_slice(), [CoreEvent::SessionCreationFailed { daemon, message }]
            if daemon == &id.node_id && message == "workspace is unavailable")
        );
        core.endpoint.close().await;
    }

    #[tokio::test]
    async fn an_old_attachment_failure_cannot_fail_a_newer_requested_chat() {
        let (core, id, state, mut outbound) = connected_core().await;
        core.attach(id.clone(), "old".into());
        let old = outbound.recv().await.unwrap();
        state.record_session_request(
            &old.message,
            state.attachment_generation.load(Ordering::Relaxed),
        );
        core.attach(id.clone(), "new".into());
        let new = outbound.recv().await.unwrap();
        state.record_session_request(
            &new.message,
            state.attachment_generation.load(Ordering::Relaxed),
        );
        let failure = |session: &str| ServerMessage::SessionOperationFailed {
            operation: mew_protocol::SessionOperation::Attach,
            session_id: Some(session.into()),
            message: "session not found".into(),
        };
        assert!(translate_message(&failure("old"), &state, &mut None, &id.node_id).is_empty());
        assert!(
            matches!(translate_message(&failure("new"), &state, &mut None, &id.node_id).as_slice(),
            [CoreEvent::SessionAttachmentFailed { session_id, .. }] if session_id == "new")
        );
        core.endpoint.close().await;
    }

    #[tokio::test]
    async fn reselecting_the_confirmed_attachment_does_not_wait_for_an_ack_the_daemon_will_not_send(
    ) {
        let (core, id, _state, mut outbound) = connected_core().await;
        core.attach(id.clone(), "confirmed".into());
        assert!(outbound.try_recv().is_err());
        assert!(core.prompt(id, "still ready".into()));
        core.endpoint.close().await;
    }

    #[tokio::test]
    async fn a_queued_creation_expires_when_the_user_selects_another_chat() {
        let (core, id, state, mut outbound) = connected_core().await;
        core.new_session(id.clone(), None, false);
        let creation = outbound.recv().await.unwrap();
        assert!(creation.ready(&state));
        core.attach(id, "chosen".into());
        assert!(!creation.ready(&state));
        core.endpoint.close().await;
    }

    #[test]
    fn attachment_failure_has_scope_even_before_any_session_is_attached() {
        let state = Arc::new(ConnState::new());
        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Connected);
        *state.requested_session.lock().unwrap() = Some("missing".into());
        state.record_session_request(
            &ClientMessage::AttachSession {
                session_id: "missing".into(),
                client_kind: mew_protocol::ClientKind::Mobile,
            },
            state.attachment_generation.load(Ordering::Relaxed),
        );

        let events = translate_message(
            &ServerMessage::SessionOperationFailed {
                operation: mew_protocol::SessionOperation::Attach,
                session_id: Some("missing".into()),
                message: "could not resume session".into(),
            },
            &state,
            &mut None,
            "daemon",
        );

        assert!(
            matches!(events.as_slice(), [CoreEvent::SessionAttachmentFailed { daemon, session_id, message }]
            if daemon == "daemon" && session_id == "missing" && message == "could not resume session")
        );
        assert!(state
            .client_state
            .lock()
            .unwrap()
            .attached_session
            .is_none());
        assert!(state.requested_session.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn offline_creation_reports_failure_and_a_queued_creation_expires_on_reconnect() {
        struct Listener(mpsc::UnboundedSender<CoreEvent>);
        impl CoreListener for Listener {
            fn on_event(&self, event: CoreEvent) {
                let _ = self.0.send(event);
            }
        }
        let (core, id, state, mut outbound) = connected_core().await;
        let (sender, mut events) = mpsc::unbounded_channel();
        core.set_listener(Arc::new(Listener(sender)));
        set_shared_connection_status(
            &state,
            mew_client_core::ConnectionStatus::Backoff {
                attempt: 0,
                error: "offline".into(),
            },
        );
        core.new_session(id.clone(), None, false);
        assert!(
            matches!(events.try_recv().unwrap(), CoreEvent::SessionCreationFailed { daemon, .. } if daemon == id.node_id)
        );
        assert!(outbound.try_recv().is_err());

        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Connected);
        core.new_session(id.clone(), None, false);
        let creation = outbound.try_recv().unwrap();
        assert!(creation.ready(&state));
        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Connecting);
        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Connected);
        assert!(!creation.ready(&state));
        core.endpoint.close().await;
    }

    async fn connected_core() -> (
        MobileCore,
        DaemonId,
        Arc<ConnState>,
        mpsc::UnboundedReceiver<QueuedCommand>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let core = MobileCore::new(vec![7; 32], dir.path().to_str().unwrap().into())
            .await
            .unwrap();
        let id = DaemonId {
            node_id: core.node_id(),
        };
        let state = Arc::new(ConnState::new());
        state
            .client_state
            .lock()
            .unwrap()
            .set_connection_status(mew_client_core::ConnectionStatus::Connected);
        let (tx, rx) = mpsc::unbounded_channel();
        core.connections.lock().unwrap().insert(
            id.node_id.clone(),
            DaemonConnection {
                tx,
                state: state.clone(),
                retry: Arc::new(Notify::new()),
                task: tokio::spawn(std::future::pending()),
            },
        );
        translate_message(
            &ServerMessage::SessionReady {
                session_id: "confirmed".into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        (core, id, state, rx)
    }

    #[tokio::test]
    async fn daemon_rename_reports_persistence_failures_through_the_mobile_api() {
        let dir = tempfile::tempdir().unwrap();
        let core = MobileCore::new(vec![7; 32], dir.path().to_str().unwrap().into())
            .await
            .unwrap();
        let id = core.add_daemon("saved-node".into(), "Original".into());
        core.rename_daemon(id.clone(), "Renamed".into()).unwrap();
        assert_eq!(core.list_daemons()[0].name, "Renamed");
        #[cfg(unix)]
        let _restore_perms = {
            use std::os::unix::fs::PermissionsExt;
            let orig = std::fs::metadata(dir.path()).unwrap().permissions();
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
            struct Restore(std::path::PathBuf, std::fs::Permissions);
            impl Drop for Restore {
                fn drop(&mut self) {
                    let _ = std::fs::set_permissions(&self.0, self.1.clone());
                }
            }
            Restore(dir.path().to_path_buf(), orig)
        };
        #[cfg(not(unix))]
        std::fs::create_dir(dir.path().join("daemons.json.tmp")).unwrap();

        let error = core.rename_daemon(id, "Unsaved".into()).unwrap_err();

        assert!(error.to_string().contains("could not save daemon nickname"));
        assert!(matches!(error, CoreError::RegistryUpdateFailed { .. }));
        assert_eq!(core.list_daemons()[0].name, "Renamed");
        core.endpoint.close().await;
    }

    #[tokio::test]
    async fn retry_now_interrupts_backoff_without_discarding_the_requested_session() {
        struct StatusListener(mpsc::UnboundedSender<DaemonStatus>);
        impl CoreListener for StatusListener {
            fn on_event(&self, event: CoreEvent) {
                if let CoreEvent::DaemonStatusChanged { status, .. } = event {
                    let _ = self.0.send(status);
                }
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let core = MobileCore::new(vec![7; 32], dir.path().to_str().unwrap().into())
            .await
            .unwrap();
        let (tx, mut statuses) = mpsc::unbounded_channel();
        core.set_listener(Arc::new(StatusListener(tx)));
        let id = core.add_daemon("invalid-node".into(), "Offline".into());
        assert!(core.retry_connection(id.clone()));
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let status = statuses.recv().await.expect("connection listener closed");
                if matches!(status, DaemonStatus::Backoff { .. }) {
                    break;
                }
            }
        })
        .await
        .expect("a retry must start a disconnected saved daemon");
        core.attach(id.clone(), "keep-this-session".into());

        assert!(core.retry_connection(id.clone()));
        tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                let status = statuses.recv().await.expect("connection listener closed");
                if matches!(status, DaemonStatus::Connecting) {
                    break;
                }
            }
        })
        .await
        .expect("manual retry must interrupt the existing one-second backoff");
        assert_eq!(
            core.connections.lock().unwrap()[&id.node_id]
                .state
                .requested_session
                .lock()
                .unwrap()
                .as_deref(),
            Some("keep-this-session")
        );

        core.disconnect(id);
        core.endpoint.close().await;
    }

    #[tokio::test]
    async fn retry_now_preserves_a_connected_daemon_and_rejects_unknown_daemons() {
        let (core, id, state, mut outbound) = connected_core().await;
        let dir = tempfile::tempdir().unwrap();
        *core.registry.lock().unwrap() =
            DaemonRegistry::load(dir.path().join("daemons.json")).unwrap();
        core.add_daemon(id.node_id.clone(), "Connected".into());

        assert!(core.retry_connection(id.clone()));
        assert!(!core.retry_connection(DaemonId {
            node_id: "unknown".into()
        }));

        assert_eq!(core.connections.lock().unwrap().len(), 1);
        assert!(Arc::ptr_eq(
            &state,
            &core.connections.lock().unwrap()[&id.node_id].state
        ));
        assert_eq!(
            core.snapshot(id.clone())
                .unwrap()
                .attached_session
                .as_deref(),
            Some("confirmed")
        );
        assert!(outbound.try_recv().is_err());
        core.disconnect(id);
        core.endpoint.close().await;
    }

    #[tokio::test]
    async fn repeated_connect_preserves_the_live_connection_and_disconnect_releases_it() {
        let dir = tempfile::tempdir().unwrap();
        let core = MobileCore::new(vec![7; 32], dir.path().to_str().unwrap().into())
            .await
            .unwrap();
        let id = core.add_daemon(core.node_id(), "self".into());
        core.connect(id.clone());
        let state = core
            .connections
            .lock()
            .unwrap()
            .get(&id.node_id)
            .unwrap()
            .state
            .clone();
        core.connect(id.clone());
        assert!(Arc::ptr_eq(
            &state,
            &core
                .connections
                .lock()
                .unwrap()
                .get(&id.node_id)
                .unwrap()
                .state
        ));
        let weak = Arc::downgrade(&state);
        drop(state);
        core.disconnect(id);
        tokio::time::timeout(Duration::from_secs(1), async {
            while weak.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("disconnect must cancel connecting and backoff tasks");
    }

    #[tokio::test]
    async fn pending_attachment_cannot_redirect_a_prompt_or_snapshot() {
        let (core, id, _state, mut rx) = connected_core().await;
        core.attach(id.clone(), "requested".into());
        assert!(matches!(
            rx.recv().await,
            Some(QueuedCommand {
                message: ClientMessage::AttachSession { .. },
                ..
            })
        ));
        assert_eq!(
            core.snapshot(id.clone())
                .unwrap()
                .attached_session
                .as_deref(),
            Some("confirmed")
        );
        core.prompt(id.clone(), "must stay in composer".into());
        assert!(
            rx.try_recv().is_err(),
            "no prompt may reach the previous session"
        );
        assert!(core.snapshot(id).unwrap().sessions[0].messages.is_empty());
    }

    #[tokio::test]
    async fn failed_prompt_send_does_not_create_a_phantom_user_message() {
        let (core, id, state, rx) = connected_core().await;
        drop(rx);
        core.prompt(id.clone(), "unsent".into());
        assert!(core.snapshot(id).unwrap().sessions[0].messages.is_empty());
        assert!(state
            .client_state
            .lock()
            .unwrap()
            .session("confirmed")
            .unwrap()
            .last_sent_prompt
            .is_none());
    }

    #[tokio::test]
    async fn accepted_prompt_survives_the_next_canonical_projection() {
        let (core, id, state, mut rx) = connected_core().await;
        core.prompt(id.clone(), "accepted".into());
        assert!(
            matches!(rx.recv().await, Some(QueuedCommand { message: ClientMessage::Prompt { text, .. }, .. }) if text == "accepted")
        );
        translate_message(
            &ServerMessage::SessionActivityChanged {
                session_id: "confirmed".into(),
                activity: mew_protocol::SessionState::Running,
                cancelled: false,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert_eq!(core.snapshot(id).unwrap().sessions[0].messages.len(), 1);
    }

    #[tokio::test]
    async fn history_for_another_session_cannot_replace_the_attached_transcript() {
        let (core, id, state, _rx) = connected_core().await;
        core.prompt(id.clone(), "current".into());
        translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: "other".into(),
                messages: vec![],
                next_cursor: None,
                replace: true,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert_eq!(core.snapshot(id).unwrap().sessions[0].messages.len(), 1);
    }

    #[tokio::test]
    async fn queued_prompt_keeps_its_origin_when_requested_attachment_changes() {
        let (core, id, state, mut rx) = connected_core().await;
        assert!(core.prompt(id.clone(), "old session".into()));
        let queued = rx.recv().await.unwrap();
        core.attach(id.clone(), "new session".into());
        assert_eq!(queued.session_id.as_deref(), Some("confirmed"));
        assert!(!queued.ready(&state));
    }

    #[tokio::test]
    async fn reconnect_requires_a_new_session_ack_before_sending() {
        let (core, id, state, _rx) = connected_core().await;
        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Connecting);
        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Connected);
        assert!(!core.prompt(id.clone(), "wait for replay".into()));
        assert!(core.snapshot(id).unwrap().attached_session.is_none());
    }

    #[tokio::test]
    async fn repeated_submission_before_running_queues_only_one_prompt() {
        let (core, id, state, mut rx) = connected_core().await;
        assert!(core.prompt(id.clone(), "first".into()));
        assert!(!core.prompt(id.clone(), "second".into()));
        let first = rx.try_recv().unwrap();
        assert!(matches!(first.message, ClientMessage::Prompt { text, .. } if text == "first"));
        assert!(rx.try_recv().is_err());
        let mut echoed = Some("first".into());
        translate_message(
            &ServerMessage::UserMessage {
                text: "first".into(),
                request_id: None,
                steered: false,
            },
            &state,
            &mut echoed,
            &id.node_id,
        );
        assert!(!core.prompt(id.clone(), "after echo".into()));
        translate_message(
            &ServerMessage::SessionActivityChanged {
                session_id: "other".into(),
                activity: mew_protocol::SessionState::Running,
                cancelled: false,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(!core.prompt(id.clone(), "after foreign activity".into()));
        translate_message(
            &ServerMessage::SessionActivityChanged {
                session_id: "confirmed".into(),
                activity: mew_protocol::SessionState::Running,
                cancelled: false,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(!core.prompt(id.clone(), "while running".into()));
        translate_message(
            &ServerMessage::SessionActivityChanged {
                session_id: "confirmed".into(),
                activity: mew_protocol::SessionState::Idle,
                cancelled: false,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(core.prompt(id.clone(), "next turn".into()));
    }

    #[tokio::test]
    async fn submission_error_and_reconnect_release_only_current_reservations() {
        let (core, id, state, mut rx) = connected_core().await;
        assert!(core.prompt(id.clone(), "first".into()));
        rx.try_recv().unwrap();
        translate_message(
            &ServerMessage::Error {
                message: "not accepted".into(),
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(core.prompt(id.clone(), "retry".into()));
        let old = rx.try_recv().unwrap();
        set_shared_connection_status(
            &state,
            mew_client_core::ConnectionStatus::Backoff {
                attempt: 0,
                error: "closed".into(),
            },
        );
        set_shared_connection_status(&state, mew_client_core::ConnectionStatus::Connected);
        translate_message(
            &ServerMessage::SessionReady {
                session_id: "confirmed".into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &state,
            &mut None,
            &id.node_id,
        );
        assert!(
            !old.ready(&state),
            "reconnect must not resubmit an old queued prompt"
        );
        assert!(core.prompt(id.clone(), "fresh".into()));
    }

    #[test]
    fn coalesced_text_keeps_its_session_when_attachment_changes() {
        let mut buffer = TextDeltaBuffer::default();
        assert!(buffer
            .push("daemon", "first".into(), "part".into(), "old".into())
            .is_none());
        let flushed = buffer
            .push("daemon", "second".into(), "part".into(), "new".into())
            .unwrap();
        assert!(
            matches!(flushed, CoreEvent::TextDelta { session_id, delta, .. } if session_id == "first" && delta == "old")
        );
        assert!(
            matches!(buffer.take("daemon"), Some(CoreEvent::TextDelta { session_id, delta, .. }) if session_id == "second" && delta == "new")
        );
        assert!(buffer.take("daemon").is_none());
    }

    #[tokio::test]
    async fn snapshot_contains_replayed_permissions_and_questions() {
        let dir = tempfile::tempdir().unwrap();
        let core = MobileCore::new(vec![7; 32], dir.path().to_str().unwrap().into())
            .await
            .unwrap();
        let conn = Arc::new(ConnState::new());
        let daemon = "node-abc".to_owned();
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        *conn.requested_session.lock().unwrap() = Some(id.into());
        conn.client_state.lock().unwrap().connection =
            Some(mew_client_core::ConnectionStatus::Connected);
        let (tx, mut outbound) = mpsc::unbounded_channel();
        core.connections.lock().unwrap().insert(
            daemon.clone(),
            DaemonConnection {
                tx,
                state: conn.clone(),
                retry: Arc::new(Notify::new()),
                task: tokio::spawn(std::future::pending()),
            },
        );
        let mut prompt = None;
        translate_message(
            &ServerMessage::SessionReady {
                session_id: id.into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        translate_message(
            &ServerMessage::PermissionRequest {
                request_id: "permission".into(),
                tool_name: "shell".into(),
                input: serde_json::json!({"command":"pwd"}),
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        translate_message(
            &ServerMessage::AskUserRequest {
                subagent: Some(mew_protocol::SubagentQuestionSource {
                    parent_call_id: "task".into(),
                    child_session_id: "child".into(),
                    name: "worker".into(),
                    display_name: Some("Curie".into()),
                }),
                request_id: "ask".into(),
                call_id: "ask-call".into(),
                questions: vec![mew_protocol::Question {
                    prompt: "which file?".into(),
                    options: vec![],
                }],
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        let snapshot = core
            .snapshot(DaemonId {
                node_id: daemon.clone(),
            })
            .unwrap();
        assert_eq!(snapshot.pending_permissions.len(), 1);
        assert_eq!(snapshot.pending_permissions[0].session_id, id);
        assert_eq!(snapshot.pending_permissions[0].request_id, "permission");
        assert_eq!(snapshot.pending_permissions[0].daemon, daemon);
        assert_eq!(snapshot.pending_ask_user.len(), 1);
        assert_eq!(snapshot.pending_ask_user[0].session_id, id);
        assert_eq!(snapshot.pending_ask_user[0].questions, ["which file?"]);
        assert_eq!(snapshot.pending_ask_user[0].daemon, daemon);
        let source = snapshot.pending_ask_user[0].subagent.as_ref().unwrap();
        assert_eq!(source.parent_call_id, "task");
        assert_eq!(source.child_session_id, "child");
        assert_eq!(source.name, "worker");
        assert_eq!(source.display_name.as_deref(), Some("Curie"));
        core.cancel_ask_user(
            DaemonId {
                node_id: daemon.clone(),
            },
            "ask".into(),
        );
        let command = outbound
            .try_recv()
            .expect("confirmed attachment should allow closing its child question");
        assert_eq!(command.session_id.as_deref(), Some(id));
        assert!(
            matches!(command.message, ClientMessage::AskUserResponse { request_id, cancelled: true, .. } if request_id == "ask")
        );
        translate_message(
            &ServerMessage::SessionHistoryPage {
                session_id: id.into(),
                messages: vec![],
                next_cursor: None,
                replace: false,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        assert_eq!(
            core.snapshot(DaemonId {
                node_id: daemon.clone()
            })
            .unwrap()
            .pending_permissions
            .len(),
            1
        );
        let ready = translate_message(
            &ServerMessage::SessionReady {
                session_id: id.into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        assert!(
            matches!(ready.as_slice(), [CoreEvent::SessionReady { daemon: ready_daemon, session_id }, CoreEvent::SessionReloaded { .. }]
            if ready_daemon == &daemon && session_id == id)
        );
        let snapshot = core.snapshot(DaemonId { node_id: daemon }).unwrap();
        assert!(snapshot.pending_permissions.is_empty());
        assert!(snapshot.pending_ask_user.is_empty());
        core.endpoint.close().await;
    }

    #[test]
    fn mobile_provider_projection_reduces_each_frame_once() {
        let conn = Arc::new(ConnState::new());
        let daemon = "node-abc".to_owned();
        let mut prompt = None;
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        translate_message(
            &ServerMessage::SessionReady {
                session_id: id.into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        let message_id = ulid::Ulid::new();
        let part_id = ulid::Ulid::new();
        translate_message(
            &ServerMessage::Provider {
                event: ProviderEventWire::PartStart {
                    part: Part::Text(mew_message::TextPart {
                        base: mew_message::PartBase {
                            id: part_id,
                            message_id,
                            session_id: ulid::Ulid::from_string(id).unwrap(),
                        },
                        text: String::new(),
                        synthetic: false,
                    }),
                },
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        translate_message(
            &ServerMessage::Provider {
                event: ProviderEventWire::PartDelta {
                    part_id,
                    field: "text".into(),
                    delta: "hello".into(),
                },
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        {
            let guard = conn.session_state.lock().unwrap();
            let session = guard.as_ref().unwrap();
            assert_eq!(session.messages[0].parts.len(), 1);
            assert_eq!(session.messages[0].parts[0].text.as_deref(), Some("hello"));
        }
        translate_message(
            &ServerMessage::Provider {
                event: ProviderEventWire::MessageEnd {
                    finish: mew_message::Finish::ToolUse,
                    usage: mew_message::Tokens {
                        input: 7,
                        output: 2,
                        ..Default::default()
                    },
                    cost: 0.01,
                    manifest: None,
                },
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        let guard = conn.session_state.lock().unwrap();
        let session = guard.as_ref().unwrap();
        assert_eq!(session.messages[0].parts.len(), 1);
        assert_eq!(session.messages[0].parts[0].text.as_deref(), Some("hello"));
        assert_eq!(session.input_tokens, 7);
        assert_eq!(session.turns, 1);
    }

    #[test]
    fn reasoning_deltas_do_not_emit_text_delta_and_tool_progress_emits_part_updated() {
        let conn = Arc::new(ConnState::new());
        let daemon = "node-abc".to_owned();
        let mut prompt = None;
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let sess_ulid = ulid::Ulid::from_string(id).unwrap();
        translate_message(
            &ServerMessage::SessionReady {
                session_id: id.into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        let msg_id = ulid::Ulid::new();
        let reasoning_id = ulid::Ulid::new();
        let tool_part_id = ulid::Ulid::new();
        translate_message(
            &ServerMessage::Provider {
                event: ProviderEventWire::PartStart {
                    part: Part::Reasoning(mew_message::ReasoningPart {
                        base: mew_message::PartBase {
                            id: reasoning_id,
                            message_id: msg_id,
                            session_id: sess_ulid,
                        },
                        text: String::new(),
                        signature: None,
                        encrypted_content: None,
                        provider_item_id: None,
                    }),
                },
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        let reasoning_events = translate_message(
            &ServerMessage::Provider {
                event: ProviderEventWire::PartDelta {
                    part_id: reasoning_id,
                    field: "text".into(),
                    delta: "secret thought".into(),
                },
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        assert!(
            !reasoning_events
                .iter()
                .any(|ev| matches!(ev, CoreEvent::TextDelta { .. })),
            "reasoning delta must not leak as TextDelta"
        );

        translate_message(
            &ServerMessage::Provider {
                event: ProviderEventWire::PartStart {
                    part: Part::ToolCall(mew_message::ToolCallPart {
                        base: mew_message::PartBase {
                            id: tool_part_id,
                            message_id: msg_id,
                            session_id: sess_ulid,
                        },
                        call_id: "call-1".into(),
                        tool_name: "bash".into(),
                        raw_input: String::new(),
                        state: mew_message::ToolState::Running(mew_message::ToolStateRunning {
                            input: serde_json::json!({"command": "echo hi"}),
                            output: String::new(),
                            time: mew_message::ToolTime {
                                start: 1,
                                end: None,
                            },
                        }),
                    }),
                },
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        let progress_events = translate_message(
            &ServerMessage::ToolProgress {
                call_id: "call-1".into(),
                chunk: "hi\n".into(),
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        assert!(progress_events.iter().any(|ev| matches!(
            ev,
            CoreEvent::PartUpdated {
                part_id,
                part_kind,
                state: Some(s),
                ..
            } if part_id == &tool_part_id.to_string() && part_kind == "tool_call" && s == "running"
        )));
    }

    #[test]
    fn mobile_activity_controls_busy_state_across_provider_completion() {
        let conn = Arc::new(ConnState::new());
        let daemon = "node-abc".to_owned();
        let mut prompt = None;
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        translate_message(
            &ServerMessage::SessionReady {
                session_id: id.into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        translate_message(
            &ServerMessage::SessionActivityChanged {
                session_id: id.into(),
                activity: mew_protocol::SessionState::Running,
                cancelled: false,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        assert!(conn.session_state.lock().unwrap().as_ref().unwrap().running);
        translate_message(
            &ServerMessage::Provider {
                event: ProviderEventWire::MessageEnd {
                    finish: mew_message::Finish::ToolUse,
                    usage: Default::default(),
                    cost: 0.0,
                    manifest: None,
                },
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        assert!(conn.session_state.lock().unwrap().as_ref().unwrap().running);
        translate_message(
            &ServerMessage::SessionActivityChanged {
                session_id: "background".into(),
                activity: mew_protocol::SessionState::Active,
                cancelled: false,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        assert!(conn.session_state.lock().unwrap().as_ref().unwrap().running);
        translate_message(
            &ServerMessage::SessionActivityChanged {
                session_id: id.into(),
                activity: mew_protocol::SessionState::Active,
                cancelled: false,
            },
            &conn,
            &mut prompt,
            &daemon,
        );
        assert!(!conn.session_state.lock().unwrap().as_ref().unwrap().running);
    }

    async fn protocol_handshake_result(pong: &str) -> anyhow::Result<ServerMessage> {
        let (client, server) = tokio::io::duplex(4096);
        let mut client = tokio_tungstenite::WebSocketStream::from_raw_socket(
            client,
            tungstenite::protocol::Role::Client,
            None,
        )
        .await;
        let mut server = tokio_tungstenite::WebSocketStream::from_raw_socket(
            server,
            tungstenite::protocol::Role::Server,
            None,
        )
        .await;
        let pong = pong.to_owned();
        let peer = tokio::spawn(async move {
            let ping = server.next().await.unwrap().unwrap();
            assert!(
                matches!(ping, Message::Text(ref text) if mew_protocol::decode_json::<ClientMessage>(text).is_ok_and(|msg| matches!(msg, ClientMessage::Ping)))
            );
            let ready = mew_protocol::encode_json(&ServerMessage::RemoteReady {
                scope: mew_protocol::RemoteScope::Control,
            })
            .unwrap();
            server.send(Message::Text(ready)).await.unwrap();
            server.send(Message::Text(pong)).await.unwrap();
        });
        let result = verify_daemon_protocol(&mut client).await;
        peer.await.unwrap();
        result
    }

    #[tokio::test]
    async fn protocol_handshake_accepts_current_daemon_after_remote_ready() {
        let current = mew_protocol::encode_json(&ServerMessage::Pong {
            version: "test".into(),
            protocol_version: mew_protocol::PROTOCOL_VERSION,
            browser_focus_preflight: false,
            scoped_session_failures: false,
        })
        .unwrap();
        let pong = protocol_handshake_result(&current).await.unwrap();
        assert!(matches!(pong, ServerMessage::Pong { .. }));
    }

    #[tokio::test]
    async fn protocol_handshake_rejects_incompatible_daemons() {
        for pong in [
            r#"{"type":"pong","version":"legacy"}"#.to_owned(),
            r#"{"type":"pong","version":"previous-native","protocol_version":1}"#.to_owned(),
            mew_protocol::encode_json(&ServerMessage::Pong {
                version: "future".into(),
                protocol_version: mew_protocol::PROTOCOL_VERSION + 1,
                browser_focus_preflight: false,
                scoped_session_failures: false,
            })
            .unwrap(),
        ] {
            let error = protocol_handshake_result(&pong).await.unwrap_err();
            assert!(error.to_string().contains("protocol"));
            assert!(error.to_string().contains("daemon"));
        }
    }

    #[cfg(test)]
    fn parse_dial_info_impl(payload: &str) -> Result<(String, Option<String>, Option<String>)> {
        mew_client_core::parse_dial_info(payload)
            .map(|info| (info.node_id, info.name, info.pairing_token))
    }

    #[test]
    fn test_parse_dial_info_raw_node_id() {
        let key = iroh::SecretKey::generate();
        let node_id = key.public().to_string();
        let (parsed, name, token) = parse_dial_info_impl(&node_id).unwrap();
        assert_eq!(parsed, node_id);
        assert!(name.is_none());
        assert!(token.is_none());
    }

    #[test]
    fn test_parse_dial_info_mew001_plain() {
        let key = iroh::SecretKey::generate();
        let node_id = key.public().to_string();
        let payload = format!("mew001:{node_id}");
        let (parsed, name, token) = parse_dial_info_impl(&payload).unwrap();
        assert_eq!(parsed, node_id);
        assert!(name.is_none());
        assert!(token.is_none());
    }

    #[test]
    fn test_parse_dial_info_mew001_json() {
        let key = iroh::SecretKey::generate();
        let node_id = key.public().to_string();
        let payload = format!(r#"mew001:{{"node_id":"{node_id}","name":"Homelab"}}"#);
        let (parsed, name, token) = parse_dial_info_impl(&payload).unwrap();
        assert_eq!(parsed, node_id);
        assert_eq!(name.as_deref(), Some("Homelab"));
        assert!(token.is_none());
    }

    #[test]
    fn test_parse_dial_info_unknown_version_rejected() {
        // mew002: is no longer specially rejected — it falls through to
        // PublicKey parsing and fails there. This is fine.
        let result = parse_dial_info_impl("mew002:something");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_dial_info_invalid_node_id() {
        let result = parse_dial_info_impl("not-a-valid-key");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("invalid NodeId"));
    }

    #[test]
    fn test_parse_dial_info_empty_mew001() {
        let result = parse_dial_info_impl("mew001:");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_dial_info_url_scheme() {
        let key = iroh::SecretKey::generate();
        let node_id = key.public().to_string();
        let payload = format!("computer.mew.mew://{node_id}");
        let (parsed, name, token) = parse_dial_info_impl(&payload).unwrap();
        assert_eq!(parsed, node_id);
        assert!(name.is_none());
        assert!(token.is_none());
    }

    #[test]
    fn test_parse_dial_info_url_scheme_extracts_pairing_token() {
        let key = iroh::SecretKey::generate();
        let node_id = key.public().to_string();
        let payload = format!("computer.mew.mew://{node_id}?token=invite-123");
        let (parsed, name, token) = parse_dial_info_impl(&payload).unwrap();
        assert_eq!(parsed, node_id);
        assert!(name.is_none());
        assert_eq!(token.as_deref(), Some("invite-123"));
    }

    #[test]
    fn test_parse_dial_info_url_scheme_empty() {
        let result = parse_dial_info_impl("computer.mew.mew://");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_dial_info_url_scheme_invalid() {
        let result = parse_dial_info_impl("computer.mew.mew://not-a-valid-key");
        assert!(result.is_err());
    }

    #[test]
    fn test_translate_session_org_nested_tools_flagged_and_terminal_events() {
        let conn = Arc::new(ConnState::new());
        let daemon_id = "node-xyz".to_string();
        let mut last_prompt: Option<String> = None;

        let group_events = translate_message(
            &ServerMessage::GroupList {
                groups: vec![mew_protocol::GroupInfo {
                    id: "g1".into(),
                    name: "Work".into(),
                    color: Some("#3366ff".into()),
                    order: 0,
                }],
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );
        assert!(matches!(
            group_events.as_slice(),
            [CoreEvent::GroupsUpdated { groups, .. }] if groups.len() == 1 && groups[0].name == "Work"
        ));

        let meta_events = translate_message(
            &ServerMessage::SessionMetaChanged {
                session_id: "s1".into(),
                archived: false,
                pinned: true,
                group_id: Some("g1".into()),
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );
        assert!(matches!(
            meta_events.as_slice(),
            [CoreEvent::SessionMetaChanged { session_id, pinned: true, group_id: Some(g), .. }]
                if session_id == "s1" && g == "g1"
        ));

        let nested_start = translate_message(
            &ServerMessage::NestedToolStart {
                parent_call_id: "py1".into(),
                call_id: "n1".into(),
                tool_name: "read".into(),
                input: serde_json::json!({"path": "README.md"}),
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );
        assert!(matches!(
            nested_start.as_slice(),
            [CoreEvent::NestedToolStarted { parent_call_id, call_id, tool_name, .. }]
                if parent_call_id == "py1" && call_id == "n1" && tool_name == "read"
        ));

        let flagged = translate_message(
            &ServerMessage::FlaggedFilesChanged {
                session_id: "s1".into(),
                files: vec![mew_protocol::FlaggedFileWire {
                    path: "src/main.rs".into(),
                    reason: Some("review".into()),
                }],
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );
        assert!(matches!(
            flagged.as_slice(),
            [CoreEvent::FlaggedFilesUpdated { files, .. }] if files.len() == 1 && files[0].path == "src/main.rs"
        ));

        let opened = translate_message(
            &ServerMessage::TerminalOpened {
                terminal_id: "t1".into(),
                cwd: Some("/tmp".into()),
                rows: 30,
                cols: 100,
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );
        assert!(matches!(
            opened.as_slice(),
            [CoreEvent::TerminalOpened {
                terminal_id,
                cwd: Some(cwd),
                rows: 30,
                cols: 100,
                ..
            }] if terminal_id == "t1" && cwd == "/tmp"
        ));

        let output = translate_message(
            &ServerMessage::TerminalOutput {
                terminal_id: "t1".into(),
                bytes: Vec::new(),
                data_base64: Some(mew_protocol::encode_terminal_bytes(b"hi\n")),
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );
        assert!(matches!(
            output.as_slice(),
            [CoreEvent::TerminalOutput { terminal_id, bytes, .. }] if terminal_id == "t1" && bytes == b"hi\n"
        ));

        let listed = translate_message(
            &ServerMessage::TerminalList {
                terminals: vec![mew_protocol::TerminalInfo {
                    terminal_id: "t1".into(),
                    cwd: "/tmp".into(),
                    rows: 30,
                    cols: 100,
                    alive: true,
                    exit_status: None,
                }],
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );
        assert!(matches!(
            listed.as_slice(),
            [CoreEvent::TerminalList { terminals, .. }]
                if terminals.len() == 1 && terminals[0].terminal_id == "t1" && terminals[0].alive
        ));
    }

    #[test]
    fn test_translate_persona_list() {
        let conn = Arc::new(ConnState::new());
        let daemon_id = "node-abc".to_string();
        let mut last_prompt: Option<String> = None;

        let msg = ServerMessage::PersonaList {
            personas: vec![
                mew_protocol::PersonaInfo {
                    name: "code-reviewer".into(),
                    description: "Reviews code".into(),
                    color: Some("#ff0000".into()),
                    active: false,
                },
                mew_protocol::PersonaInfo {
                    name: "explainer".into(),
                    description: "Explains things".into(),
                    color: None,
                    active: true,
                },
            ],
        };

        let events = translate_message(&msg, &conn, &mut last_prompt, &daemon_id);
        assert_eq!(events.len(), 1);
        match &events[0] {
            CoreEvent::PersonaList { daemon, personas } => {
                assert_eq!(*daemon, daemon_id);
                assert_eq!(personas.len(), 2);
                assert_eq!(personas[0].name, "code-reviewer");
                assert_eq!(personas[0].color.as_deref(), Some("#ff0000"));
                assert!(!personas[0].active);
                assert_eq!(personas[1].name, "explainer");
                assert!(personas[1].active);
            }
            other => panic!("expected PersonaList, got {:?}", other),
        }
        // Verify ConnState was updated.
        let stored = conn.available_personas.lock().unwrap();
        assert_eq!(stored.len(), 2);
        // Verify current_persona was synced from the active flag.
        assert_eq!(
            conn.current_persona.lock().unwrap().as_deref(),
            Some("explainer")
        );
        let shared = conn.client_state.lock().unwrap();
        assert_eq!(shared.personas.len(), 2);
        assert_eq!(shared.current_persona.as_deref(), Some("explainer"));
    }

    #[test]
    fn test_translate_reduces_session_and_required_action_into_shared_state() {
        let conn = Arc::new(ConnState::new());
        let daemon_id = "node-abc".to_string();
        let mut last_prompt: Option<String> = None;

        translate_message(
            &ServerMessage::SessionReady {
                session_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
                cwd: Some("/tmp/project".into()),
                scratch: false,
                model: Some("fake".into()),
                provider: Some("fake".into()),
                permission_mode: Some("standard".into()),
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );
        translate_message(
            &ServerMessage::PermissionRequest {
                request_id: "request-1".into(),
                tool_name: "shell".into(),
                input: serde_json::json!({"command": "pwd"}),
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );

        let shared = conn.client_state.lock().unwrap();
        let session = shared
            .session("01ARZ3NDEKTSV4RRFFQ69G5FAV")
            .expect("shared session");
        assert_eq!(
            shared.attached_session.as_deref(),
            Some(session.session_id.as_str())
        );
        assert_eq!(session.pending_actions.len(), 1);
        assert_eq!(session.pending_actions[0].request_id, "request-1");
    }

    #[test]
    fn test_nested_tool_events_update_shared_session_state() {
        let conn = Arc::new(ConnState::new());
        let daemon_id = "node-abc".to_string();
        let mut last_prompt = None;
        let session_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let session_ulid = ulid::Ulid::from_string(session_id).unwrap();
        let message_id = ulid::Ulid::new();
        for message in [
            ServerMessage::SessionReady {
                session_id: session_id.into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            ServerMessage::Provider {
                event: mew_message::ProviderEventWire::PartStart {
                    part: mew_message::Part::ToolCall(mew_message::ToolCallPart {
                        base: mew_message::PartBase {
                            id: ulid::Ulid::new(),
                            message_id,
                            session_id: session_ulid,
                        },
                        tool_name: "python".into(),
                        call_id: "py".into(),
                        state: mew_message::ToolState::Pending(mew_message::ToolStatePending {
                            input: serde_json::json!({"source":"pass"}),
                            time: mew_message::ToolTime {
                                start: 0,
                                end: None,
                            },
                        }),
                        raw_input: String::new(),
                    }),
                },
            },
            ServerMessage::NestedToolStart {
                parent_call_id: "py".into(),
                call_id: "py:1".into(),
                tool_name: "read".into(),
                input: serde_json::json!({"path":"notes.txt"}),
            },
            ServerMessage::NestedToolEnd {
                parent_call_id: "py".into(),
                call_id: "py:1".into(),
                success: true,
                error: None,
                output_bytes: Some(4),
            },
        ] {
            translate_message(&message, &conn, &mut last_prompt, &daemon_id);
        }
        let client = conn.client_state.lock().unwrap();
        let calls = &client.session(session_id).unwrap().messages[0]
            .assistant
            .as_ref()
            .unwrap()
            .nested_tool_calls;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].status, mew_message::NestedToolStatus::Completed);
        assert_eq!(calls[0].output_bytes, Some(4));
    }

    #[test]
    fn test_translate_queues_typed_shared_events_for_platform_adapters() {
        let conn = Arc::new(ConnState::new());
        let daemon_id = "node-abc".to_string();
        let mut last_prompt: Option<String> = None;
        let session_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

        translate_message(
            &ServerMessage::SessionReady {
                session_id: session_id.into(),
                cwd: Some("/tmp/project".into()),
                scratch: false,
                model: Some("fake".into()),
                provider: Some("fake".into()),
                permission_mode: Some("standard".into()),
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );
        translate_message(
            &ServerMessage::PermissionRequest {
                request_id: "request-1".into(),
                tool_name: "shell".into(),
                input: serde_json::json!({"command": "pwd"}),
            },
            &conn,
            &mut last_prompt,
            &daemon_id,
        );

        let events = conn.take_shared_events();
        assert!(matches!(
            events.as_slice(),
            [
                mew_client_core::ClientEvent::SessionReady { session_id: ready_id },
                mew_client_core::ClientEvent::RequiredActionChanged {
                    session_id: action_session_id,
                    request_id,
                },
            ] if ready_id == session_id
                && action_session_id == session_id
                && request_id == "request-1"
        ));
    }

    #[test]
    fn test_translate_persona_switched() {
        let conn = Arc::new(ConnState::new());
        let daemon_id = "node-abc".to_string();
        let mut last_prompt: Option<String> = None;

        let msg = ServerMessage::PersonaSwitched {
            name: "explainer".into(),
        };

        let events = translate_message(&msg, &conn, &mut last_prompt, &daemon_id);
        assert_eq!(events.len(), 1);
        match &events[0] {
            CoreEvent::PersonaSwitched { daemon, name } => {
                assert_eq!(name, "explainer");
                assert_eq!(*daemon, daemon_id);
            }
            other => panic!("expected PersonaSwitched, got {:?}", other),
        }
        assert_eq!(
            conn.current_persona.lock().unwrap().as_deref(),
            Some("explainer")
        );
    }

    #[test]
    fn test_translate_session_queue_changed() {
        let conn = Arc::new(ConnState::new());
        let daemon_id = "node-abc".to_string();
        let mut last_prompt: Option<String> = None;

        let msg = ServerMessage::SessionQueueChanged {
            session_id: "sess-1".into(),
            items: vec![
                mew_protocol::QueuedMessageWire {
                    id: "q-1".into(),
                    text: "follow up".into(),
                    attachments: vec![],
                    mode: mew_protocol::QueueMode::FollowUp,
                    created_at: 1,
                },
                mew_protocol::QueuedMessageWire {
                    id: "q-2".into(),
                    text: "steer".into(),
                    attachments: vec![],
                    mode: mew_protocol::QueueMode::Steer,
                    created_at: 2,
                },
            ],
        };

        let events = translate_message(&msg, &conn, &mut last_prompt, &daemon_id);
        assert_eq!(events.len(), 1);
        match &events[0] {
            CoreEvent::QueueChanged {
                daemon,
                session_id,
                items,
            } => {
                assert_eq!(daemon, &daemon_id);
                assert_eq!(session_id, "sess-1");
                assert_eq!(
                    items,
                    &vec![
                        MobileQueuedMessage {
                            id: "q-1".into(),
                            text: "follow up".into(),
                            steer: false,
                        },
                        MobileQueuedMessage {
                            id: "q-2".into(),
                            text: "steer".into(),
                            steer: true,
                        },
                    ]
                );
            }
            other => panic!("expected QueueChanged, got {:?}", other),
        }
    }

    #[test]
    fn test_translate_compacting_retry_steered_and_cancelled() {
        let conn = Arc::new(ConnState::new());
        let daemon = "node-abc".to_string();
        let mut last_prompt: Option<String> = None;

        translate_message(
            &ServerMessage::SessionReady {
                session_id: "confirmed".into(),
                cwd: None,
                scratch: false,
                model: None,
                provider: None,
                permission_mode: None,
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );

        // 1. SessionCompacting start and finish with removed messages.
        let start_events = translate_message(
            &ServerMessage::SessionCompacting {
                session_id: "confirmed".into(),
                active: true,
                removed: None,
                summary: None,
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        assert!(matches!(
            start_events.as_slice(),
            [CoreEvent::SessionCompacting { session_id, active: true, removed: None, summary: None, .. }]
                if session_id == "confirmed"
        ));

        let end_events = translate_message(
            &ServerMessage::SessionCompacting {
                session_id: "confirmed".into(),
                active: false,
                removed: Some(9),
                summary: Some("## Goal & Constraints\nKeep tests green".into()),
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        assert!(matches!(
            end_events.as_slice(),
            [CoreEvent::SessionCompacting { session_id, active: false, removed: Some(9), summary: Some(summary), .. }]
                if session_id == "confirmed" && summary.contains("## Goal & Constraints")
        ));
        {
            let ss_lock = conn.session_state.lock().unwrap();
            let ss = ss_lock.as_ref().unwrap();
            assert_eq!(ss.messages.len(), 1);
            assert_eq!(ss.messages[0].role, "system");
            assert_eq!(ss.messages[0].parts[0].kind, state::PartKind::Compaction);
            assert_eq!(ss.messages[0].parts[0].compaction_removed, Some(9));
            assert_eq!(
                ss.messages[0].parts[0].text.as_deref(),
                Some("## Goal & Constraints\nKeep tests green")
            );
        }

        // 2. Steered user message survives subsequent canonical syncs.
        translate_message(
            &ServerMessage::UserMessage {
                text: "focus on tests".into(),
                request_id: None,
                steered: true,
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        {
            let ss_lock = conn.session_state.lock().unwrap();
            let ss = ss_lock.as_ref().unwrap();
            assert_eq!(ss.messages.len(), 2);
            assert!(ss.messages[1].steered);
        }

        // 3. RetryWait emits CoreEvent::RetryWait.
        let retry_events = translate_message(
            &ServerMessage::Provider {
                event: ProviderEventWire::RetryWait {
                    attempt: 1,
                    max_attempts: 3,
                    delay_secs: 5,
                    reason: "overloaded".into(),
                },
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        assert!(matches!(
            retry_events.as_slice(),
            [CoreEvent::RetryWait { session_id, attempt: 1, max_attempts: 3, delay_secs: 5, reason, .. }]
                if session_id == "confirmed" && reason == "overloaded"
        ));

        // 4. Assistant message then cancelled idle marks assistant cancelled and emits cancelled: true.
        translate_message(
            &ServerMessage::Provider {
                event: ProviderEventWire::PartStart {
                    part: Part::Text(mew_message::TextPart {
                        base: mew_message::PartBase {
                            id: ulid::Ulid::new(),
                            message_id: ulid::Ulid::new(),
                            session_id: ulid::Ulid::new(),
                        },
                        text: "partial".into(),
                        synthetic: false,
                    }),
                },
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        let idle_events = translate_message(
            &ServerMessage::SessionActivityChanged {
                session_id: "confirmed".into(),
                activity: mew_protocol::SessionState::Idle,
                cancelled: true,
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        assert!(matches!(
            idle_events.as_slice(),
            [CoreEvent::SessionActivityChanged { session_id, running: false, cancelled: true, .. }]
                if session_id == "confirmed"
        ));
        let ss_lock = conn.session_state.lock().unwrap();
        let last_msg = ss_lock.as_ref().unwrap().messages.last().unwrap();
        assert_eq!(last_msg.role, "assistant");
        assert!(last_msg.cancelled);
    }

    #[tokio::test]
    async fn translates_mention_candidates_file_preview_models_and_prompt_attachments() {
        let (core, id, conn, mut outbound) = connected_core().await;
        let mut last_prompt = None;
        let daemon = id.node_id.clone();

        // 1. MentionCandidates & list_mention_candidates
        core.list_mention_candidates(id.clone());
        let sent = outbound.recv().await.unwrap();
        assert!(matches!(sent.message, ClientMessage::ListMentionCandidates));
        let events = translate_message(
            &ServerMessage::MentionCandidates {
                skills: vec![mew_protocol::MentionCandidate {
                    name: "clarify".into(),
                    description: "Clarify UX text".into(),
                }],
                subagents: vec![mew_protocol::MentionCandidate {
                    name: "research".into(),
                    description: "Read-only research".into(),
                }],
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        assert!(matches!(
            events.as_slice(),
            [CoreEvent::MentionCandidates { skills, subagents, .. }]
                if skills.len() == 1 && skills[0].name == "clarify"
                && subagents.len() == 1 && subagents[0].name == "research"
        ));

        // 2. read_file_preview + FilePreview / FilePreviewError
        core.read_file_preview(
            id.clone(),
            "confirmed".into(),
            "src/main.rs".into(),
            Some(4096),
        );
        let sent = outbound.recv().await.unwrap();
        assert!(matches!(
            sent.message,
            ClientMessage::ReadFilePreview { ref session_id, ref path, max_bytes: Some(4096), scoped_errors: true }
                if session_id == "confirmed" && path == "src/main.rs"
        ));
        let preview_events = translate_message(
            &ServerMessage::FilePreview {
                session_id: Some("confirmed".into()),
                path: "src/main.rs".into(),
                content: "fn main() {}".into(),
                truncated: false,
                language: Some("rust".into()),
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        assert!(matches!(
            preview_events.as_slice(),
            [CoreEvent::FilePreviewLoaded { session_id, path, content, truncated: false, language, .. }]
                if session_id == "confirmed" && path == "src/main.rs" && content == "fn main() {}" && language.as_deref() == Some("rust")
        ));
        let preview_err = translate_message(
            &ServerMessage::FilePreviewError {
                session_id: "confirmed".into(),
                path: "missing.rs".into(),
                error: "not found".into(),
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        assert!(matches!(
            preview_err.as_slice(),
            [CoreEvent::FilePreviewFailed { session_id, path, error, .. }]
                if session_id == "confirmed" && path == "missing.rs" && error == "not found"
        ));

        // 3. ModelList preserves display_name
        let model_events = translate_message(
            &ServerMessage::ModelList {
                models: vec![mew_protocol::ModelInfo {
                    id: "deepseek/deepseek-v4".into(),
                    provider: "deepseek".into(),
                    model: "deepseek-v4".into(),
                    display_name: Some("DeepSeek V4".into()),
                    description: None,
                    thinking_variants: vec![],
                    thinking_budget: None,
                    thinking_always_on: false,
                    context_window: Some(128_000),
                }],
            },
            &conn,
            &mut last_prompt,
            &daemon,
        );
        assert!(matches!(
            model_events.as_slice(),
            [CoreEvent::ModelList { models, .. }]
                if models[0].display_name.as_deref() == Some("DeepSeek V4")
        ));
        assert_eq!(
            conn.models.lock().unwrap()[0].display_name.as_deref(),
            Some("DeepSeek V4")
        );

        // 4. send_prompt_with_attachments records FilePart locally and forwards Attachment wire objects
        assert!(core.send_prompt_with_attachments(
            id,
            "".into(),
            vec![events::PromptAttachment {
                path: "data:image/png;base64,iVBOR==".into(),
                mime: Some("image/png".into()),
            }],
        ));
        let sent = outbound.recv().await.unwrap();
        assert!(matches!(
            sent.message,
            ClientMessage::Prompt { ref text, ref attachments }
                if text.is_empty() && attachments.len() == 1 && attachments[0].mime.as_deref() == Some("image/png")
        ));
        let ss_lock = conn.session_state.lock().unwrap();
        let last = ss_lock.as_ref().unwrap().messages.last().unwrap();
        assert_eq!(last.parts.len(), 1);
        assert_eq!(last.parts[0].kind, state::PartKind::File);
        assert_eq!(last.parts[0].file_mime.as_deref(), Some("image/png"));
    }
}
