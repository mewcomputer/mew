//! Wire protocol for mew daemon ↔ frontend communication.
//!
//! The daemon owns the agent loop and streams events to connected frontends.
//! Frontends send commands (prompts, cancellations, permission decisions).
//!
//! Wire format: JSON over WebSocket (text frames). MessagePack will be added
//! later as binary frames — same schema, different codec.
//!
//! The protocol mirrors `AgentEvent` but replaces the `oneshot::Sender`
//! channels with request/response pairs keyed by a `request_id`. The daemon
//! sends a `PermissionRequest` or `AskUserRequest` with an ID; the frontend
//! responds with `PermissionResponse` or `AskUserResponse` using the same ID.

pub use mew_message::SubagentQuestionSource;
pub use mew_message::TurnSummary;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// Metadata for a daemon-owned interactive terminal session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub terminal_id: String,
    pub cwd: String,
    pub rows: u16,
    pub cols: u16,
    #[serde(default)]
    pub alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_status: Option<String>,
}

/// Encode raw terminal bytes as standard base64 for compact JSON transport.
pub fn encode_terminal_bytes(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Decode terminal bytes from `data_base64` when present, falling back to legacy `bytes`.
pub fn decode_terminal_bytes(bytes: &[u8], data_base64: Option<&str>) -> Vec<u8> {
    if let Some(encoded) = data_base64 {
        if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(encoded) {
            return decoded;
        }
    }
    bytes.to_vec()
}

/// Wire revision required by native clients. Increment for incompatible changes.
pub const PROTOCOL_VERSION: u32 = 5;

pub const DEFAULT_HISTORY_PAGE_LIMIT: usize = 24;

/// History page size for the phone. It folds a whole turn into one collapsed
/// row, so a page of 24 messages does not fill a screen. These pages carry no
/// turn manifests, which keeps them cheap.
pub const MOBILE_HISTORY_PAGE_LIMIT: usize = 80;

fn default_history_page_limit() -> usize {
    DEFAULT_HISTORY_PAGE_LIMIT
}

pub mod command_registry;
pub mod local_auth;

pub use command_registry::{is_known, lookup, CommandDef, CommandLocus, BUILTIN_COMMANDS};

// ---------------------------------------------------------------------------
// Client → Daemon messages
// ---------------------------------------------------------------------------

/// A message from the frontend to the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Authenticate an iroh connection before any daemon operation. The
    /// daemon derives the granted scope from the transport-side pairing
    /// record; the client never gets to choose its own authority.
    RemoteHello {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        device_name: String,
    },
    /// Create a new session.
    NewSession {
        /// Working directory for the session. Defaults to the daemon's cwd.
        cwd: Option<String>,
        /// Create an isolated scratch workspace with no base project folder.
        #[serde(default)]
        scratch: bool,
        /// What kind of client is connecting (TUI, Web, etc.).
        #[serde(default)]
        client_kind: ClientKind,
    },

    /// Create a new session and assign it to an existing group before it is
    /// attached to the client.
    NewSessionInGroup {
        /// Working directory for the session. Defaults to the daemon's cwd.
        cwd: Option<String>,
        /// Create an isolated scratch workspace with no base project folder.
        #[serde(default)]
        scratch: bool,
        group_id: String,
        /// What kind of client is connecting (TUI, Web, etc.).
        #[serde(default)]
        client_kind: ClientKind,
    },

    /// Attach to an existing session (active or idle). If the session is idle,
    /// the daemon loads its persisted history from disk.
    AttachSession {
        /// Session ID to attach to.
        session_id: String,
        /// What kind of client is connecting (TUI, Web, etc.).
        #[serde(default)]
        client_kind: ClientKind,
    },

    /// Load an older page of an attached session's history. `before` is the
    /// zero-based message index immediately before the currently loaded page.
    /// The daemon returns messages in chronological order, ending before this
    /// cursor.
    LoadSessionHistory {
        session_id: String,
        before: usize,
        #[serde(default = "default_history_page_limit")]
        limit: usize,
    },

    /// Load a whole-session turn index: one summary per turn, so a minimap can
    /// render every turn without paging through the whole transcript.
    LoadSessionIndex {
        session_id: String,
    },

    /// List all sessions known to the daemon (active + persisted idle).
    ListSessions,

    /// Delete a session from disk and remove it from the active list.
    DeleteSession {
        session_id: String,
    },

    /// Delete a session and report whether the requested deletion completed.
    DeleteSessionConfirmed {
        session_id: String,
        request_id: String,
    },

    /// Rename a session (set a custom title).
    RenameSession {
        session_id: String,
        title: String,
    },

    /// Read the daemon's automation preferences.
    ReadAutomationSettings,

    /// Import legacy preferences only when no daemon preferences exist.
    MigrateAutomationSettings {
        auto_title_enabled: Option<bool>,
        auto_summary_enabled: Option<bool>,
    },

    /// Read daemon-owned defaults and authorized devices. Requires full control.
    ReadDaemonSettings {
        request_id: String,
    },
    /// Copy the attached chat's confirmed policy into defaults for future chats.
    SaveSessionDefaults {
        session_id: String,
        request_id: String,
    },
    /// Resume using the daemon's configured startup defaults for future chats.
    ResetSessionDefaults {
        request_id: String,
    },
    RevokeDevice {
        device_id: String,
        request_id: String,
    },
    /// Enable or disable live iroh remote access on a running daemon.
    SetRemoteAccess {
        enabled: bool,
        request_id: String,
    },
    /// Change the daemon's `[web_search]` settings. Only the fields present are
    /// written to `config.toml`; the reply carries the full `WebSearchInfo`.
    /// Requires the same authorization as `SetRemoteAccess`.
    SetWebSearchSettings {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        request_id: String,
    },
    /// Replace the router's nano/micro/deci models in `config.toml`. Empty
    /// strings clear the corresponding tier.
    SetRouterTiers {
        provider: String,
        nano: String,
        micro: String,
        deci: String,
        request_id: String,
    },
    /// Create a short-lived single-use QR pairing invite for the active remote endpoint.
    CreatePairingInvite {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<RemoteScope>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl_secs: Option<u64>,
    },

    /// Enable or disable automatically generated titles for the daemon.
    SetAutoTitle {
        enabled: bool,
    },

    /// Enable or disable idle session summaries for the entire daemon.
    SetAutoSummary {
        enabled: bool,
    },

    /// Send a prompt to the active session. The daemon streams events back.
    Prompt {
        text: String,
        /// Optional file attachments (e.g. image paths).
        #[serde(default)]
        attachments: Vec<Attachment>,
    },
    /// Submit to an explicit attached session. Accepted means the input and
    /// request ID were committed to its transcript, independently of turn outcome.
    SubmitPrompt {
        session_id: String,
        request_id: String,
        text: String,
        #[serde(default)]
        attachments: Vec<Attachment>,
    },
    /// Reconcile an uncertain submission without starting another turn.
    ReadPromptReceipt {
        session_id: String,
        request_id: String,
    },

    /// Cancel the current turn.
    Cancel,

    /// Inject a short user message as guidance into the running turn's *next*
    /// provider request (even a tool-call continuation). Unlike `Prompt`, this
    /// does not start a new turn; it steers the current one. If no turn is
    /// running, the guidance is picked up by the next turn.
    Guide {
        text: String,
    },

    /// Respond to a `PermissionRequest` from the daemon.
    PermissionResponse {
        request_id: String,
        decision: PermissionDecision,
    },

    /// Respond to an `AskUserRequest` from the daemon.
    AskUserResponse {
        request_id: String,
        /// Close this question without supplying answers.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cancelled: bool,
        /// One answer per question, in order.
        answers: Vec<String>,
    },

    /// Respond to a `GoalProposed` from the daemon. `accepted = true` activates
    /// the goal; `accepted = false` rejects it.
    GoalResponse {
        request_id: String,
        accepted: bool,
    },

    /// Run a slash command on the daemon (the ones that mutate agent state).
    SlashCommand {
        command: String,
    },

    /// List available models from all configured providers.
    ListModels,

    /// List skill and subagent names for the inline @ picker.
    ListMentionCandidates,

    /// Switch the active session to a different model.
    SwitchModel {
        /// Provider ID (e.g. "deepseek", "anthropic").
        provider: String,
        /// Model ID within that provider.
        model: String,
    },

    /// Set or clear the thinking/reasoning variant for the active session.
    /// Pass an empty string or "none" to disable thinking. Numeric token
    /// budgets ride this message as the string convention `"budget:<n>"`
    /// (e.g. `"budget:8192"`); the daemon clamps/snaps the value to the
    /// model's declared range.
    SetThinkingVariant {
        /// Variant name (e.g. "high", "max", "thinking"), `"budget:<n>"`,
        /// or empty/none to disable.
        variant: String,
    },

    /// Set the permission mode for the active session.
    /// Mode is one of: "standard", "permissive", "auto", "auto_plus", "dangerous".
    SetPermissionMode {
        /// Lowercase mode id (see `mew_hooks::PermissionMode::id`).
        mode: String,
    },

    // -- Phase 2: groups & archive --
    CreateGroup {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    UpdateGroup {
        group_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<u32>,
    },
    DeleteGroup {
        group_id: String,
    },
    AssignSessionGroup {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position: Option<u32>,
    },
    ArchiveSession {
        session_id: String,
        archived: bool,
    },
    PinSession {
        session_id: String,
        pinned: bool,
    },

    // -- Phase 3: File service --
    ListDir {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default)]
        scoped_errors: bool,
    },
    /// Browse user-accessible directories before a session exists.
    ListFilesystemDir {
        path: Option<String>,
    },
    ReadFilePreview {
        session_id: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<u64>,
        #[serde(default)]
        scoped_errors: bool,
    },
    /// Read a workspace file (image, video, zip, etc.) as base64 bytes for
    /// inline rendering or download on remote/mobile clients.
    ReadFileBytes {
        session_id: String,
        path: String,
        request_id: String,
    },
    GitStatus {
        session_id: String,
        #[serde(default)]
        scoped_errors: bool,
    },
    ReadSessionDiff {
        session_id: String,
        request_id: String,
    },
    ReadSessionFileDiff {
        session_id: String,
        request_id: String,
        path: String,
    },
    /// Read a bounded chunk from a job owned by the attached session.
    ReadJobOutput {
        session_id: String,
        job_id: String,
        request_id: String,
        offset: u64,
    },
    ReadSubagentHistory {
        session_id: String,
        child_session_id: String,
        request_id: String,
    },
    GuideSubagent {
        session_id: String,
        child_session_id: String,
        request_id: String,
        text: String,
    },
    ReadSubagentMessageReceipt {
        session_id: String,
        child_session_id: String,
        request_id: String,
    },
    /// Compare and edit one todo without replacing its identity or dependencies.
    UpdateTodo {
        session_id: String,
        request_id: String,
        #[serde(flatten)]
        edit: TodoEdit,
    },
    WatchWorkspace {
        session_id: String,
        enabled: bool,
    },
    OpenPath {
        session_id: String,
        path: String,
    },

    // -- Flagged files --
    /// Unflag a file (remove from the session's flagged-files set).
    UnflagFile {
        session_id: String,
        path: String,
    },

    // -- Personas --
    /// List available personas for the active session.
    ListPersonas,

    /// Switch the active session to a different persona.
    SwitchPersona {
        /// Persona name (must match one returned by `ListPersonas`).
        name: String,
    },

    // -- Projects --
    /// List known projects (recent session cwds + configured workspace.roots).
    /// Does NOT require a session — used before creating one to populate a
    /// project picker. The daemon responds with `ServerMessage::ProjectList`.
    ListProjects,
    /// Pin or unpin a canonical workspace in the daemon-owned project list.
    PinProject {
        path: String,
        pinned: bool,
    },

    /// Regenerate the session title from the conversation history.
    /// Useful when auto-title was disabled or the first message was a poor title source.
    /// The daemon extracts the first user message, calls the LLM for a concise title,
    /// persists it via `set_custom_title`, and broadcasts `SessionTitleChanged`.
    RegenerateTitle {
        session_id: String,
    },

    /// Ping the daemon for liveness check and version negotiation.
    /// The daemon responds with `ServerMessage::Pong` including its wire revision.
    Ping,

    // -- Browser --
    /// Register a ready local native page for this conversation.
    RegisterBrowserPage {
        session_id: String,
        page_instance: String,
        cdp_endpoint: String,
        target_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus_url: Option<String>,
    },
    /// Revoke this connection's matching page generation.
    UnregisterBrowserPage {
        session_id: String,
        page_instance: String,
    },
    /// Navigate the attached session's registered browser page.
    BrowserOpen {
        url: String,
        /// Frontend-owned tab identity, echoed by browser responses.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    /// Return the active page's accessibility snapshot.
    BrowserSnapshot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    /// Capture the active page as a base64-encoded PNG.
    BrowserScreenshot {
        annotate: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    /// Click an accessibility ref or CSS selector.
    BrowserClick {
        selector: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    /// Fill an input identified by an accessibility ref or CSS selector.
    BrowserFill {
        selector: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    /// Press a keyboard key in the active page.
    BrowserPress {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    /// Close the browser session.
    BrowserClose {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },

    // -- Native terminal ----------------------------------------------------
    /// Open an interactive shell owned by the daemon.
    /// When `cwd` is omitted, uses the attached session's workspace or daemon cwd.
    TerminalOpen {
        rows: u16,
        cols: u16,
        #[serde(default)]
        pixel_width: u16,
        #[serde(default)]
        pixel_height: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    /// Write raw bytes to the active terminal's stdin.
    TerminalInput {
        terminal_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        bytes: Vec<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_base64: Option<String>,
    },
    /// Resize the active terminal grid without restarting the shell.
    TerminalResize {
        terminal_id: String,
        rows: u16,
        cols: u16,
        #[serde(default)]
        pixel_width: u16,
        #[serde(default)]
        pixel_height: u16,
    },
    /// Close and terminate the specified terminal shell.
    TerminalClose {
        terminal_id: String,
    },
    /// List live daemon-owned terminal shells.
    TerminalList,
    /// Attach this connection to an existing daemon-owned terminal and replay its buffer.
    TerminalAttach {
        terminal_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rows: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cols: Option<u16>,
        #[serde(default)]
        pixel_width: u16,
        #[serde(default)]
        pixel_height: u16,
    },
    /// Detach this connection from a terminal without terminating its shell.
    TerminalDetach {
        terminal_id: String,
    },

    // -- Attachments ---------------------------------------------------------
    /// Upload an attachment blob to the daemon's content-addressed store.
    UploadAttachment {
        request_id: String,
        mime: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filename: Option<String>,
        data_base64: String,
    },
    /// Fetch an attachment blob by content ID from the daemon's blob store.
    GetAttachment {
        request_id: String,
        id: String,
    },
    /// Fetch a staged artifact file for a session (used by remote/mobile clients).
    ReadArtifact {
        request_id: String,
        session_id: String,
        artifact_id: String,
        path: String,
    },

    // -- Queued messages & interruptions ------------------------------------
    /// Submit a prompt while the session is busy (as a follow-up or steer interrupt),
    /// or start it immediately if idle.
    EnqueueMessage {
        session_id: String,
        request_id: String,
        text: String,
        #[serde(default)]
        attachments: Vec<Attachment>,
        #[serde(default)]
        mode: QueueMode,
    },
    /// Edit text or promote mode on a queued message.
    UpdateQueuedMessage {
        session_id: String,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<QueueMode>,
    },
    /// Remove a pending queued message before it runs.
    RemoveQueuedMessage {
        session_id: String,
        id: String,
    },

    // -- Plugin / extension slash commands -----------------------------------
    /// Request the list of dynamically registered plugin slash commands.
    ListPluginCommands,
    /// Execute a plugin-registered slash command in the context of a session.
    ExecutePluginCommand {
        session_id: String,
        name: String,
        args: String,
        request_id: String,
    },

    // -- Sandboxed plugin UI panels ------------------------------------------
    /// Request the list of UI panels provided by enabled extensions.
    ListPluginPanels,
    /// Read the HTML entry file for an extension UI panel.
    ReadPluginPanel {
        extension: String,
        panel_id: String,
        request_id: String,
    },
    /// Forward an action payload from a panel iframe to its owning extension.
    PluginPanelAction {
        extension: String,
        panel_id: String,
        session_id: String,
        request_id: String,
        payload: serde_json::Value,
    },
    /// Subscribe or unsubscribe to per-token provider events from a persistent
    /// child session owned by the attached parent session.
    SubscribeChildSession {
        session_id: String,
        child_session_id: String,
        subscribe: bool,
    },
    /// Submit a follow-up prompt directly to a persistent child session owned
    /// by the attached parent session.
    PromptChildSession {
        session_id: String,
        child_session_id: String,
        request_id: String,
        text: String,
    },
}

/// What kind of client is connected to a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    /// Terminal UI (`mew chat --connect`).
    Tui,
    /// Browser-based web UI.
    Web,
    /// Native desktop app with access to the in-app browser.
    Desktop,
    /// Headless CLI script.
    Cli,
    /// Mobile app (iOS / Android).
    Mobile,
    /// A client connected through the opt-in remote daemon transport.
    Remote,
    /// Unknown / unspecified.
    #[default]
    Unknown,
}

/// Authority granted to a remote client by the daemon owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteScope {
    /// Read session state and workspace previews, but do not drive a turn.
    Observe,
    /// Send prompts and answer requests, but do not change workspace files.
    Collaborate,
    /// Full daemon authority, including mutating tools subject to permissions.
    Control,
}

/// Public device metadata. Pairing credentials and their digests never cross the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDeviceInfo {
    pub id: String,
    pub name: String,
    pub node_id: String,
    pub scope: Option<RemoteScope>,
    pub paired_at: Option<u64>,
}

/// Snapshot of daemon-wide automation settings included in `DaemonSettings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationSettingsInfo {
    pub auto_title_enabled: bool,
    pub auto_summary_enabled: bool,
}

/// Snapshot of live remote-access state included in `DaemonSettings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteAccessInfo {
    pub supported: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
}

/// Snapshot of the `web_search` tool's configuration, included in
/// `DaemonSettings`. Mirrors `config.toml`'s `[web_search]` section plus
/// whether each provider's api key currently resolves; the tool is registered
/// only when `enabled` and the selected provider is `configured`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchInfo {
    pub enabled: bool,
    /// Selected provider id (`"tavily"` or `"exa"`).
    pub provider: String,
    /// Every supported provider, so a client can render the choices without
    /// hardcoding them.
    pub providers: Vec<WebSearchProviderInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchProviderInfo {
    pub id: String,
    pub configured: bool,
}

/// Current router model-size tiers from `config.toml`, included in `DaemonSettings`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterInfo {
    /// The designated router provider id.
    pub provider: String,
    /// Tiers in display order. Empty `model` means unset (falls back).
    pub tiers: Vec<RouterTierInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterTierInfo {
    pub id: String,
    pub model: String,
}

/// A skill or subagent definition offered by the inline @ picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionCandidate {
    pub name: String,
    pub description: String,
}

/// Info about a single available model, returned by `ListModels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// Fully-qualified ID: "provider/model" (e.g. "deepseek/deepseek-v4-flash").
    pub id: String,
    /// Provider ID (e.g. "deepseek").
    pub provider: String,
    /// Model ID within the provider (e.g. "deepseek-v4-flash").
    pub model: String,
    /// Catalog-provided name for display. Absent for unnamed models and older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Human-readable description for the picker UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Available thinking/reasoning variants for this model. Empty if the
    /// model doesn't support configurable thinking.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thinking_variants: Vec<ThinkingVariantInfo>,
    /// Numeric thinking-budget range, when the model accepts a
    /// `thinking_budget` token cap (e.g. Qwen3.8-max). `None` means the
    /// model has no configurable budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_budget: Option<ThinkingBudgetInfo>,
    /// True when thinking is always on for this model and cannot be disabled
    /// (e.g. MiniMax M4 / M3.1-Flash). UIs omit the "Off" option and the
    /// daemon rejects disable requests.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub thinking_always_on: bool,
    /// Maximum context window in tokens, if known from the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
}

/// A named thinking/reasoning variant (e.g. "high", "max", "thinking").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingVariantInfo {
    /// Display name (e.g. "high", "max", "thinking").
    pub name: String,
}

/// Numeric thinking-budget range for models that accept a `thinking_budget`
/// token cap. Budget selection rides `SetThinkingVariant` as the string
/// convention `"budget:<n>"` (clamped/snapped to `min..=max` by `step` by
/// the daemon); no dedicated message type exists for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingBudgetInfo {
    pub min: i64,
    pub max: i64,
    pub step: i64,
    pub default: i64,
    /// Canonical budget (in tokens) for each named effort variant, so UIs
    /// can seed a slider position from the active effort level.
    #[serde(default)]
    pub by_effort: Vec<(String, i64)>,
}

/// Session lifecycle state as exposed by the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Active,
    Idle,
    /// A turn is currently in progress (provider streaming or tool execution).
    Running,
}

/// Metadata returned by `ListSessions` for one session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub state: SessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<i64>,
    /// Persisted title: generated from the first prompt or renamed by the user.
    /// This is what clients show in the title slot; `summary` is a longer recap
    /// and does not stand in for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// AI-generated summary of the conversation (if enabled and generated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub client_count: usize,
    /// Working directory for the session, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// True if this session uses an isolated per-session scratch workspace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scratch: bool,
    /// Canonical workspace identity used for client-side grouping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_path: Option<String>,
    /// True if the last turn ended with an error.
    #[serde(default)]
    pub last_turn_failed: bool,
    /// True if this session has been archived.
    #[serde(default)]
    pub archived: bool,
    /// True if this session is pinned (exempt from auto-archive).
    #[serde(default)]
    pub pinned: bool,
    /// ID of the group this session belongs to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    /// Cumulative diff stats, if any file changes have been recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_stats: Option<mew_message::ChangeStats>,
    /// Cumulative token usage and cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SessionUsageWire>,
    /// Current context occupancy: latest request's prompt size in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    /// Count of pending permission requests (needs human approval).
    #[serde(default)]
    pub pending_permissions: u32,
    /// Count of pending questions (ask_user awaiting response).
    #[serde(default)]
    pub pending_questions: u32,
    /// First user message text (truncated), used as a display title fallback
    /// when the session has no title. Populated by the daemon from session
    /// history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_message: Option<String>,
    /// Latest non-empty user or assistant message text (truncated), used as a
    /// preview fallback when the session has no summary. Populated by the
    /// daemon from session history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
}

/// Wire-format usage stats for a session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionUsageWire {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost: f64,
    pub turns: u32,
}

impl From<&mew_message::SessionUsage> for SessionUsageWire {
    fn from(u: &mew_message::SessionUsage) -> Self {
        Self {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cache_read_tokens: u.cache_read_tokens,
            cache_write_tokens: u.cache_write_tokens,
            cost: u.cost,
            turns: u.turns,
        }
    }
}

impl From<SessionUsageWire> for mew_message::SessionUsage {
    fn from(u: SessionUsageWire) -> Self {
        Self {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cache_read_tokens: u.cache_read_tokens,
            cache_write_tokens: u.cache_write_tokens,
            cost: u.cost,
            turns: u.turns,
        }
    }
}

/// Delivery mode for a queued message while a turn is running.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueMode {
    #[default]
    FollowUp,
    Steer,
}

/// A pending message queued on a daemon session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedMessageWire {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub mode: QueueMode,
    pub created_at: i64,
}

/// A file attachment for a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub path: String,
    /// MIME type if known (e.g. "image/png").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
}

/// The outcome of a permission check. Mirrors `mew_hooks::PermissionDecision`
/// but is serializable and owned by this crate to avoid a cross-crate coupling
/// for frontends that don't depend on `mew-hooks`.
/// Note that snake case is used for the wire format, so e.g. `AllowOnce` becomes `"allow_once"`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

impl From<mew_hooks::PermissionDecision> for PermissionDecision {
    fn from(d: mew_hooks::PermissionDecision) -> Self {
        match d {
            mew_hooks::PermissionDecision::AllowOnce => Self::AllowOnce,
            mew_hooks::PermissionDecision::AllowSession => Self::AllowSession,
            mew_hooks::PermissionDecision::Deny => Self::Deny,
            // Prompt is a daemon-internal decision; frontends never send it.
            mew_hooks::PermissionDecision::Prompt => Self::Deny,
        }
    }
}

impl From<PermissionDecision> for mew_hooks::PermissionDecision {
    fn from(d: PermissionDecision) -> Self {
        match d {
            PermissionDecision::AllowOnce => Self::AllowOnce,
            PermissionDecision::AllowSession => Self::AllowSession,
            PermissionDecision::Deny => Self::Deny,
        }
    }
}

// ---------------------------------------------------------------------------
// Daemon → Frontend messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptStatus {
    Accepted,
    Rejected,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionOperation {
    Create,
    Attach,
}

/// A message from the daemon to the frontend.
///
/// This is the wire representation of `AgentEvent`. The variants that carry
/// `oneshot::Sender` in `AgentEvent` become ID-paired requests here; the
/// frontend responds with a `ClientMessage` using the same `request_id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    PromptReceipt {
        session_id: String,
        request_id: String,
        status: PromptStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Confirms the scope granted to an authenticated remote connection.
    RemoteReady {
        scope: RemoteScope,
    },
    /// Sent after `NewSession` succeeds. The session is ready for prompts.
    /// `model` and `provider` are the daemon's current model, so the
    /// frontend can display it immediately without a separate ListModels round-trip.
    SessionReady {
        session_id: String,
        /// The session's workspace, when one is available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// True if this session uses an isolated per-session scratch workspace.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        scratch: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        /// Current permission mode (lowercase id). Absent means "standard".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<String>,
    },

    /// A failed session command, scoped before any attachment exists.
    /// A create operation has no session ID yet.
    SessionOperationFailed {
        operation: SessionOperation,
        session_id: Option<String>,
        message: String,
    },

    SessionDeletionResult {
        session_id: String,
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },

    /// An error before or outside a session turn.
    Error {
        message: String,
    },

    // -- Streaming events (map 1:1 to AgentEvent variants without channels) --
    /// A raw provider streaming event (text chunks, tool-call parts, etc.).
    Provider {
        event: mew_message::ProviderEventWire,
    },

    /// A user message was sent to this session. Broadcast to all
    /// attached clients so multi-device clients see the prompt.
    /// Acknowledged submissions carry their exact request identity.
    UserMessage {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        steered: bool,
    },

    /// A tool execution has started.
    ToolStart {
        call_id: String,
    },

    /// A tool execution has finished.
    ToolEnd {
        call_id: String,
        success: bool,
    },

    /// A Python cell started a nested tool call.
    NestedToolStart {
        parent_call_id: String,
        call_id: String,
        tool_name: String,
        input: serde_json::Value,
    },

    /// A Python cell finished a nested tool call.
    NestedToolEnd {
        parent_call_id: String,
        call_id: String,
        success: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_bytes: Option<usize>,
    },

    /// A part's content or state has changed.
    PartUpdated {
        part_id: mew_message::PartId,
        part: mew_message::Part,
    },

    /// A tool produced intermediate output while running.
    ToolProgress {
        call_id: String,
        chunk: String,
    },

    /// A terminal error occurred.
    ErrorEvent {
        message: String,
    },

    // -- Request/response pairs (replaces oneshot::Sender variants) --
    /// Request user approval for a tool call.
    PermissionRequest {
        request_id: String,
        tool_name: String,
        /// The tool input as JSON.
        input: serde_json::Value,
    },

    /// Request user approval for a path outside the workspace.
    WorkspacePermissionRequest {
        request_id: String,
        path: String,
    },

    /// Ask the user one to four free-text questions.
    AskUserRequest {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subagent: Option<SubagentQuestionSource>,
        call_id: String,
        questions: Vec<Question>,
    },

    /// Present a proposed goal for user approval (from `propose_goal`). The
    /// frontend responds with `GoalResponse`.
    GoalProposed {
        request_id: String,
        call_id: String,
        objective: String,
    },

    // -- Subagent events --
    SubagentStart {
        parent_call_id: String,
        name: String,
        child_session_id: String,
        display_name: Option<String>,
    },

    SubagentStatus {
        parent_call_id: String,
        tool_name: String,
        message: String,
    },

    SubagentEnd {
        parent_call_id: String,
        child_session_id: String,
        outcome: SubagentOutcome,
        #[serde(default)]
        manifests: Vec<mew_message::TurnManifest>,
    },

    /// A permission request from a child subagent.
    SubagentPermissionRequest {
        request_id: String,
        parent_call_id: String,
        tool_name: String,
        input: serde_json::Value,
    },

    // -- Session-level events --
    /// The session's todo list changed.
    TodosUpdated {
        todos: Vec<Todo>,
    },
    TodoUpdated {
        session_id: String,
        request_id: String,
        todos: Vec<Todo>,
    },
    TodoUpdateError {
        session_id: String,
        request_id: String,
        message: String,
    },

    /// Authoritative task activity when attaching to a session.
    SessionActivitySnapshot {
        session_id: String,
        subagents: Vec<SubagentActivity>,
        jobs: Vec<JobActivity>,
    },

    /// A background shell job state changed.
    JobUpdate {
        job_id: String,
        command: String,
        state: String,
    },

    /// A slash command produced a text result.
    SlashResult {
        text: String,
    },

    /// Broadcast when a pending permission / ask-user / subagent-permission
    /// request has been resolved by any attached client. All frontends should
    /// dismiss the matching modal.
    RequestResolved {
        request_id: String,
    },

    /// Broadcast when the session context has been cleared (e.g. `/clear`).
    /// All attached clients should wipe their message list.
    SessionCleared,

    // -- Session management --
    /// Response to `ListSessions`.
    SessionList {
        sessions: Vec<SessionInfo>,
    },

    /// Legacy full message history replay for a resumed session. New clients
    /// should handle `SessionHistoryPage` instead.
    SessionHistory {
        messages: Vec<mew_message::Message>,
    },

    /// A bounded history page for a resumed session. The first page replaces
    /// the client's transcript with the newest messages; subsequent pages are
    /// prepended as the user scrolls toward the top.
    SessionHistoryPage {
        session_id: String,
        messages: Vec<mew_message::Message>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_cursor: Option<usize>,
        replace: bool,
    },
    /// Response to `LoadSessionIndex`: every turn in the session, oldest first.
    /// Re-sent whenever a turn completes so the index stays current.
    SessionIndex {
        session_id: String,
        turns: Vec<TurnSummary>,
    },
    JobOutput {
        session_id: String,
        job_id: String,
        request_id: String,
        offset: u64,
        next_offset: u64,
        output: String,
        done: bool,
        incomplete: bool,
    },
    JobOutputError {
        session_id: String,
        job_id: String,
        request_id: String,
        message: String,
    },
    SubagentHistory {
        session_id: String,
        child_session_id: String,
        request_id: String,
        messages: Vec<mew_message::Message>,
        error: Option<String>,
    },
    SubagentMessageReceipt {
        session_id: String,
        child_session_id: String,
        request_id: String,
        status: PromptStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },

    // -- Model management --
    /// Response to `ListModels`: the full set of models the daemon can build.
    ModelList {
        models: Vec<ModelInfo>,
    },

    /// Response to `ListMentionCandidates` for the attached session.
    MentionCandidates {
        skills: Vec<MentionCandidate>,
        subagents: Vec<MentionCandidate>,
    },

    /// Current values after reading or updating automation settings.
    AutomationSettings {
        /// Shared by every connection to this daemon.
        auto_title_enabled: bool,
        /// Shared by every connection to this daemon.
        auto_summary_enabled: bool,
        /// Whether the daemon has saved automation preferences.
        #[serde(default)]
        initialized: bool,
    },

    DaemonSettings {
        /// None denotes a change notification to other authorized clients.
        request_id: Option<String>,
        defaults: Option<mew_message::SessionPolicy>,
        /// None when this daemon has no remote device manager.
        devices: Option<Vec<PairedDeviceInfo>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        automation: Option<AutomationSettingsInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteAccessInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        web_search: Option<WebSearchInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        router: Option<RouterInfo>,
    },
    PairingInvite {
        request_id: String,
        node_id: String,
        payload: String,
        expires_at: u64,
    },
    DaemonSettingsFailed {
        request_id: String,
        message: String,
    },

    /// The daemon-wide summary preference changed through another connection.
    AutoSummaryChanged {
        enabled: bool,
    },

    /// Response to `SwitchModel`: confirms the switch succeeded.
    ModelSwitched {
        provider: String,
        model: String,
    },

    /// Response to `SetThinkingVariant`: confirms the variant was applied.
    /// `variant` is `None` when thinking was disabled.
    ThinkingVariantChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variant: Option<String>,
    },

    /// Broadcast when the permission mode changes. Sent to all attached
    /// clients so multi-device stays in sync.
    PermissionModeChanged {
        /// Lowercase mode id (e.g. "standard", "dangerous").
        mode: String,
    },

    /// A new client attached to the session. Broadcast to all other clients.
    ClientAttached {
        client_id: u64,
        client_kind: ClientKind,
    },

    /// A client detached from the session. Broadcast to remaining clients.
    ClientDetached {
        client_id: u64,
    },

    /// The daemon generated a title for the session. Frontends should update
    /// their session title display.
    SessionTitleChanged {
        session_id: String,
        title: String,
    },

    /// The daemon generated a summary for an idle session. Frontends
    /// should display this in the session list / detail view.
    SessionSummaryChanged {
        session_id: String,
        summary: String,
    },

    // -- Phase 1: session activity & stats --
    SessionActivityChanged {
        session_id: String,
        activity: SessionState,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cancelled: bool,
    },
    SessionStatsChanged {
        session_id: String,
        added: u64,
        removed: u64,
        files_changed: u64,
    },

    // -- Phase 2: groups --
    GroupList {
        groups: Vec<GroupInfo>,
    },
    GroupsChanged {
        groups: Vec<GroupInfo>,
    },

    // -- Phase 3: File service responses --
    DirListing {
        session_id: String,
        path: String,
        entries: Vec<DirEntry>,
    },
    DirListingError {
        session_id: String,
        path: String,
        error: String,
    },
    FilesystemDirListing {
        path: String,
        entries: Vec<DirEntry>,
    },
    FilePreview {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        path: String,
        content: String,
        truncated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
    },
    /// Binary workspace file response for inline media or download.
    FileBytes {
        request_id: String,
        session_id: String,
        path: String,
        mime: String,
        data_base64: String,
        size: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    FilePreviewError {
        session_id: String,
        path: String,
        error: String,
    },
    GitStatusResult {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        entries: Vec<GitEntry>,
    },
    GitStatusError {
        session_id: String,
        error: String,
    },
    SessionDiff {
        session_id: String,
        request_id: String,
        files: Vec<mew_diff::FileDiff>,
    },
    SessionDiffError {
        session_id: String,
        request_id: String,
        message: String,
    },
    FsChanged {
        #[serde(default)]
        session_id: String,
        paths: Vec<String>,
    },

    // -- Cost & usage --
    /// Broadcast at turn end with updated cumulative usage.
    SessionUsageChanged {
        session_id: String,
        usage: SessionUsageWire,
        /// Current context occupancy after the turn, if known.
        #[serde(default)]
        context_tokens: Option<u64>,
    },

    // -- Notifications --
    /// Cross-session alert (permission needed, turn complete, etc.).
    /// Sent to ALL clients regardless of session attachment.
    SessionAlert {
        session_id: String,
        title: String,
        kind: AlertKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },

    // -- Flagged files visibility --
    /// Broadcast when the flagged-files set changes.
    FlaggedFilesChanged {
        session_id: String,
        files: Vec<FlaggedFileWire>,
    },

    // -- Session meta changes (archive/pin/group) --
    /// Broadcast when a session's archived/pinned/group_id changes,
    /// so all clients can update their session rail.
    SessionMetaChanged {
        session_id: String,
        #[serde(default)]
        archived: bool,
        #[serde(default)]
        pinned: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
    },

    // -- "Needs you" attention --
    /// Broadcast when a session's pending permission/question count changes.
    SessionAttentionChanged {
        session_id: String,
        pending_permissions: u32,
        pending_questions: u32,
    },

    // -- Personas --
    /// Response to `ListPersonas`: the full set of personas available
    /// to the active session.
    PersonaList {
        personas: Vec<PersonaInfo>,
    },

    /// Confirmation that an explicit persona selection succeeded.
    PersonaSwitched {
        name: String,
    },

    /// Response to `ClientMessage::Ping`. Carries the daemon's version
    /// so clients can detect version skew.
    Pong {
        /// Daemon version string (e.g. "0.2.0").
        version: String,
        /// Missing in legacy daemons, which are incompatible with this revision.
        #[serde(default)]
        protocol_version: u32,
        /// Supports the registered page's local focus callback before keyboard input.
        #[serde(default)]
        browser_focus_preflight: bool,
        /// Reports lifecycle failures with their operation and session identity.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        scoped_session_failures: bool,
    },

    /// Response to `ListProjects`. Contains deduped project directories
    /// derived from session metadata.
    ProjectList {
        projects: Vec<ProjectInfo>,
    },

    // -- Browser --
    BrowserSnapshot {
        snapshot: String,
        url: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    BrowserPageRegistration {
        session_id: String,
        page_instance: String,
        error: Option<String>,
    },
    BrowserScreenshot {
        data: String,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    BrowserState {
        open: bool,
        url: Option<String>,
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },
    /// A browser operation failed. The tab identity prevents a late error
    /// from replacing the state of whichever tab is active now.
    BrowserError {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
    },

    // -- Native terminal ----------------------------------------------------
    /// Confirms that a terminal shell is open or attached for this connection.
    TerminalOpened {
        terminal_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default)]
        rows: u16,
        #[serde(default)]
        cols: u16,
    },
    /// Raw bytes emitted by the terminal shell. The client owns ANSI parsing
    /// and presentation so the daemon remains transport-only here.
    TerminalOutput {
        terminal_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        bytes: Vec<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_base64: Option<String>,
    },
    /// Snapshot of daemon-owned terminal shells.
    TerminalList {
        terminals: Vec<TerminalInfo>,
    },
    /// The terminal shell exited and will not accept more input.
    TerminalExited {
        terminal_id: String,
        status: String,
    },
    /// A terminal operation failed without taking down the daemon connection.
    TerminalError {
        terminal_id: Option<String>,
        message: String,
    },

    // -- Attachments ---------------------------------------------------------
    AttachmentUploaded {
        request_id: String,
        id: String,
        url: String,
        mime: String,
        size: u64,
    },
    AttachmentData {
        request_id: String,
        id: String,
        data_base64: String,
        size: u64,
    },
    ArtifactFile {
        request_id: String,
        mime: String,
        data_base64: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },

    // -- Queued messages -----------------------------------------------------
    SessionQueueChanged {
        session_id: String,
        items: Vec<QueuedMessageWire>,
    },

    // -- Compaction status ---------------------------------------------------
    SessionCompacting {
        session_id: String,
        active: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        removed: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },

    // -- Plugin / extension slash commands -----------------------------------
    PluginCommands {
        commands: Vec<PluginSlashCommand>,
    },
    PluginCommandResult {
        session_id: String,
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },

    // -- Sandboxed plugin UI panels ------------------------------------------
    PluginPanels {
        panels: Vec<PluginPanelInfo>,
    },
    PluginPanelContent {
        extension: String,
        panel_id: String,
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        html: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    PluginPanelActionResult {
        extension: String,
        panel_id: String,
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    PluginPanelEvent {
        extension: String,
        panel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        payload: serde_json::Value,
    },
    PluginPanelOpen {
        extension: String,
        panel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    PluginPanelStatus {
        extension: String,
        panel_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        badge: Option<String>,
    },
    ChildSessionStream {
        session_id: String,
        child_session_id: String,
        event: mew_message::ProviderEventWire,
    },
}

/// Wire representation of a plugin-registered slash command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSlashCommand {
    pub name: String,
    pub description: String,
}

/// Wire representation of a sandboxed HTML UI panel provided by an extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPanelInfo {
    pub extension: String,
    pub panel_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Wire-format info about a flagged file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlaggedFileWire {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A known project directory, returned by `ListProjects`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectInfo {
    /// Absolute path to the project directory.
    pub path: String,
    /// Human-friendly display name (last path component).
    pub display_name: String,
    /// Number of sessions in this project.
    pub session_count: u32,
    /// Timestamp of the last activity in this project (epoch seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<i64>,
    /// Whether this workspace is pinned in the daemon-owned sidebar order.
    #[serde(default)]
    pub pinned: bool,
}

/// Wire-format info about a persona, returned by `ListPersonas`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaInfo {
    /// Persona name (unique identifier).
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// Optional color token for UI display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Whether this persona is currently active.
    pub active: bool,
}

/// Alert kind for cross-session notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    TurnComplete,
    TurnFailed,
    PermissionNeeded,
    InputNeeded,
}

/// A question for `AskUserRequest`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Question {
    pub prompt: String,
    pub options: Vec<QuestionOption>,
}

/// An option within a question.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

/// The outcome of a subagent run.
///
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentOutcome {
    Completed,
    Cancelled,
    Failed { reason: String },
}

/// An active subagent task, keyed by its parent tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentActivity {
    pub task_id: String,
    pub child_session_id: Option<String>,
    pub name: String,
    pub display_name: Option<String>,
    pub status: String,
    pub tool_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobActivity {
    pub job_id: String,
    pub command: String,
    pub state: String,
}

/// A todo item, mirroring `mew_agent::Todo` but serializable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Todo {
    pub id: usize,
    pub content: String,
    pub status: String,
    pub depends_on: Vec<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TodoEdit {
    pub todo_id: usize,
    pub expected_content: String,
    pub expected_status: String,
    pub content: String,
    pub status: String,
}

/// Metadata for a session group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub order: u32,
}

/// One entry in a directory listing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// One entry in a git status result.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct GitEntry {
    pub path: String,
    pub status: GitFileStatus,
}

/// Git file status, simplified from porcelain output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitFileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

// ---------------------------------------------------------------------------
// Extension protocol surface (additive — no changes to existing types)
// ---------------------------------------------------------------------------

/// Protocol version for extension handshake. The daemon rejects mismatches
/// with a clear message. The SDK majors in lockstep with this.
pub const EXTENSION_PROTOCOL_VERSION: u32 = 1;

/// A message from an extension process to the daemon.
///
/// The first message on any extension connection is always `ExtensionHello`.
/// After the daemon responds with `ExtensionReady`, the extension may send
/// any of the other variants.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExtensionMessage {
    /// Handshake: sent first by the extension.
    ExtensionHello {
        name: String,
        version: String,
        protocol_version: u32,
        /// Capability IDs requested (strings from `Capability::id()`).
        requested_capabilities: Vec<String>,
        /// Hook IDs this extension subscribes to (e.g. ["on-system-prompt",
        /// "on-tool-execute-before"]).
        hook_subscriptions: Vec<String>,
        /// Event types this extension subscribes to (e.g. ["MessageEnd",
        /// "ToolEnd"]). Empty means no events.
        event_subscriptions: Vec<String>,
    },

    /// Response to a hook request from the daemon.
    HookResponse {
        request_id: String,
        /// The raw JSON result string, or "block:reason" / "suppress".
        outcome: String,
    },

    /// Call a session method (requires `sessions:*` capability).
    ExtensionListSessions,

    ExtensionAttachSession {
        session_id: String,
    },

    ExtensionNewSession {
        cwd: Option<String>,
    },

    ExtensionPrompt {
        session_id: String,
        text: String,
    },

    ExtensionCancel {
        session_id: String,
    },

    /// Subscribe to events (requires `events` capability).
    ExtensionSubscribeEvents {
        /// Event types to receive (e.g. ["MessageEnd", "ToolEnd"]).
        types: Vec<String>,
    },

    /// Resolve a permission prompt (requires `permissions:resolve`).
    ExtensionResolvePermission {
        request_id: String,
        decision: String,
    },

    /// Call a host function (notify, storage, set_ui — under `ui`/`storage`).
    ExtensionHostCall(ExtensionHostCall),

    /// Read session history (requires `sessions:read`).
    ExtensionReadSessionHistory {
        session_id: String,
    },
}

/// A message from the daemon to an extension process.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonMessage {
    /// Handshake response: grants (a subset of) requested capabilities.
    ExtensionReady {
        /// Capability IDs that were granted.
        granted: Vec<String>,
        /// Daemon's protocol version.
        protocol_version: u32,
    },

    /// Handshake rejected (version mismatch or invalid capabilities).
    ExtensionRejected { reason: String },

    /// A hook request: the extension must respond with `HookResponse`
    /// using the same `request_id`.
    HookRequest {
        request_id: String,
        /// Hook method name (e.g. "on-system-prompt", "on-permission-ask").
        hook: String,
        /// Parameters as a JSON value.
        params: serde_json::Value,
    },

    /// An event the extension subscribed to.
    ExtensionEvent(Box<ExtensionEvent>),

    /// Response to `ExtensionListSessions`.
    SessionList { sessions: Vec<SessionInfo> },

    /// Response to `ExtensionAttachSession` / `ExtensionNewSession`.
    SessionAttached { session_id: String },

    /// Response to `ExtensionReadSessionHistory`.
    SessionHistory {
        session_id: String,
        messages: Vec<mew_message::Message>,
    },

    /// Response to `ExtensionHostCall`.
    HostCallResult { result: String },

    /// A permission request surfaced to the extension (for
    /// `permissions:resolve` — the extension should respond with
    /// `ExtensionResolvePermission`).
    PermissionRequest {
        request_id: String,
        session_id: String,
        tool: String,
        input: serde_json::Value,
        current_decision: String,
    },

    /// Error response for any extension request.
    Error { message: String },
}

/// An event delivered to an extension.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExtensionEvent {
    /// Session lifecycle: created, turn ended, tool ran — no message bodies.
    SessionCreated {
        session_id: String,
        cwd: String,
    },
    SessionDestroyed {
        session_id: String,
    },
    TurnEnded {
        session_id: String,
    },
    ToolStarted {
        session_id: String,
        tool: String,
    },
    ToolEnded {
        session_id: String,
        tool: String,
        success: bool,
    },
    /// Full message content (requires `events` with `content: full`).
    MessageEnd {
        session_id: String,
        message: Box<mew_message::Message>,
    },
    /// The extension's event queue overflowed — some events were dropped.
    Lagged {
        count: u64,
    },
}

/// A host function call from the extension to the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum ExtensionHostCall {
    /// Show a toast notification (requires `ui`).
    Notify { message: String },
    /// Set an input-area widget (requires `ui`).
    SetUi { key: String, value: String },
    /// Read from namespaced storage (always granted).
    StorageRead { key: String },
    /// Write to namespaced storage (always granted).
    StorageWrite { key: String, value: String },
    /// Delete from namespaced storage (always granted).
    StorageDelete { key: String },
    /// Read own config subtree (always granted).
    ConfigRead { key: String },
}

/// Encode a message as a JSON string (WebSocket text frame).
pub fn encode_json<T: Serialize>(msg: &T) -> Result<String, serde_json::Error> {
    serde_json::to_string(msg)
}

/// Decode a message from a JSON string (WebSocket text frame).
pub fn decode_json<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, serde_json::Error> {
    serde_json::from_str(text)
}

// ---------------------------------------------------------------------------
// Conversions from agent types to wire types
// ---------------------------------------------------------------------------

/// Convert a `ProviderEvent` to its wire representation.
/// (Free function because orphan rules prevent a `From` impl in this crate.)
pub fn provider_event_to_wire(e: &mew_provider::ProviderEvent) -> mew_message::ProviderEventWire {
    match e {
        mew_provider::ProviderEvent::PartStart { part } => {
            mew_message::ProviderEventWire::PartStart { part: part.clone() }
        }
        mew_provider::ProviderEvent::PartDelta {
            part_id,
            field,
            delta,
        } => mew_message::ProviderEventWire::PartDelta {
            part_id: *part_id,
            field: field.to_string(),
            delta: delta.clone(),
        },
        mew_provider::ProviderEvent::PartEnd { part_id } => {
            mew_message::ProviderEventWire::PartEnd { part_id: *part_id }
        }
        mew_provider::ProviderEvent::MessageEnd {
            finish,
            usage,
            cost,
        } => mew_message::ProviderEventWire::MessageEnd {
            finish: *finish,
            usage: *usage,
            cost: *cost,
            manifest: None,
        },
        mew_provider::ProviderEvent::RetryWait {
            attempt,
            max_attempts,
            delay_secs,
            reason,
        } => mew_message::ProviderEventWire::RetryWait {
            attempt: *attempt,
            max_attempts: *max_attempts,
            delay_secs: *delay_secs,
            reason: reason.clone(),
        },
        mew_provider::ProviderEvent::Error(e) => mew_message::ProviderEventWire::Error(e.clone()),
    }
}

/// Convert a `SubagentOutcome` to its wire representation.
pub fn subagent_outcome_to_wire(o: &mew_subagents::SubagentOutcome) -> SubagentOutcome {
    match o {
        mew_subagents::SubagentOutcome::Completed => SubagentOutcome::Completed,
        mew_subagents::SubagentOutcome::Cancelled => SubagentOutcome::Cancelled,
        mew_subagents::SubagentOutcome::Failed { reason } => SubagentOutcome::Failed {
            reason: reason.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- Helpers -------------------------------------------------------------

    fn round_trip<T: Serialize + serde::de::DeserializeOwned>(msg: &T) -> T {
        let json = encode_json(msg).unwrap();
        decode_json(&json).unwrap()
    }

    #[test]
    fn test_tagged_enums() {
        // Verify the serde tag produces {"type": "..."} shape.
        let msg = ClientMessage::Cancel;
        let json = encode_json(&msg).unwrap();
        assert!(json.contains(r#""type":"cancel""#));
    }

    #[test]
    fn legacy_pong_defaults_to_an_incompatible_revision() {
        let pong: ServerMessage = decode_json(r#"{"type":"pong","version":"0.2.0"}"#).unwrap();
        assert!(matches!(
            pong,
            ServerMessage::Pong {
                protocol_version: 0,
                ..
            }
        ));
    }

    #[test]
    fn pong_reports_scoped_session_failures_only_when_advertised() {
        let legacy: ServerMessage =
            decode_json(r#"{"type":"pong","version":"old","protocol_version":3}"#).unwrap();
        assert!(matches!(
            legacy,
            ServerMessage::Pong {
                scoped_session_failures: false,
                ..
            }
        ));
        let current: ServerMessage = decode_json(r#"{"type":"pong","version":"new","protocol_version":3,"scoped_session_failures":true}"#).unwrap();
        assert!(matches!(
            current,
            ServerMessage::Pong {
                scoped_session_failures: true,
                ..
            }
        ));
    }

    #[test]
    fn legacy_pong_has_no_browser_focus_preflight_capability() {
        for json in [
            r#"{"type":"pong","version":"0.2.0"}"#,
            r#"{"type":"pong","version":"0.2.0","protocol_version":3}"#,
            r#"{"type":"pong","version":"0.2.0","protocol_version":3,"browser_focus_preflight":false}"#,
        ] {
            let pong: ServerMessage = decode_json(json).unwrap();
            assert!(matches!(
                pong,
                ServerMessage::Pong {
                    browser_focus_preflight: false,
                    ..
                }
            ));
        }
    }

    #[test]
    fn retired_plan_approval_responses_are_rejected() {
        let response =
            r#"{"type":"plan_approval_response","request_id":"old-request","approved":true}"#;
        assert!(decode_json::<ClientMessage>(response).is_err());
    }

    #[test]
    fn retired_handoff_events_are_rejected() {
        for event in [
            r#"{"type":"plan_approval_request","request_id":"old-request","call_id":"old-call","plan_path":"PLAN.md","plan_markdown":"plan","persona":"builder"}"#,
            r#"{"type":"persona_switch_requested","name":"builder"}"#,
        ] {
            assert!(decode_json::<ServerMessage>(event).is_err());
        }
    }

    #[test]
    fn client_message_prompt_with_attachments_roundtrip() {
        let m = ClientMessage::Prompt {
            text: "look at this".into(),
            attachments: vec![
                Attachment {
                    path: "/x.png".into(),
                    mime: Some("image/png".into()),
                },
                Attachment {
                    path: "/y.jpg".into(),
                    mime: None,
                },
            ],
        };
        let j = encode_json(&m).unwrap();
        // Omitting mime should not serialize (skip_serializing_if).
        assert!(!j.contains(r#""mime":null"#));
        match round_trip(&m) {
            ClientMessage::Prompt { text, attachments } => {
                assert_eq!(text, "look at this");
                assert_eq!(attachments.len(), 2);
                assert_eq!(attachments[0].path, "/x.png");
                assert_eq!(attachments[0].mime.as_deref(), Some("image/png"));
                assert_eq!(attachments[1].mime, None);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn terminal_open_and_exit_tags_are_stable() {
        let open = encode_json(&ClientMessage::TerminalOpen {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
            cwd: Some("/tmp".into()),
        })
        .unwrap();
        assert!(open.contains(r#""type":"terminal_open""#));
        assert!(open.contains(r#""cwd":"/tmp""#));

        // Legacy payload without pixel dimensions or cwd still decodes.
        let legacy_open: ClientMessage =
            decode_json(r#"{"type":"terminal_open","rows":30,"cols":100}"#).unwrap();
        match legacy_open {
            ClientMessage::TerminalOpen {
                rows,
                cols,
                pixel_width,
                pixel_height,
                cwd,
            } => {
                assert_eq!((rows, cols, pixel_width, pixel_height), (30, 100, 0, 0));
                assert!(cwd.is_none());
            }
            _ => panic!("expected TerminalOpen"),
        }

        // Legacy bytes array and new data_base64 both decode.
        let legacy_out: ServerMessage =
            decode_json(r#"{"type":"terminal_output","terminal_id":"t1","bytes":[104,105]}"#)
                .unwrap();
        match legacy_out {
            ServerMessage::TerminalOutput {
                bytes, data_base64, ..
            } => {
                assert_eq!(decode_terminal_bytes(&bytes, data_base64.as_deref()), b"hi");
            }
            _ => panic!("expected TerminalOutput"),
        }

        let b64 = encode_terminal_bytes(b"\x1b[32mok\x1b[0m\r\n");
        let b64_msg = encode_json(&ClientMessage::TerminalInput {
            terminal_id: "t1".into(),
            bytes: Vec::new(),
            data_base64: Some(b64.clone()),
        })
        .unwrap();
        assert!(!b64_msg.contains(r#""bytes""#));
        let decoded_in: ClientMessage = decode_json(&b64_msg).unwrap();
        match decoded_in {
            ClientMessage::TerminalInput {
                bytes, data_base64, ..
            } => {
                assert_eq!(
                    decode_terminal_bytes(&bytes, data_base64.as_deref()),
                    b"\x1b[32mok\x1b[0m\r\n"
                );
            }
            _ => panic!("expected TerminalInput"),
        }

        let list = encode_json(&ClientMessage::TerminalList).unwrap();
        assert!(list.contains(r#""type":"terminal_list""#));
        let attach = encode_json(&ClientMessage::TerminalAttach {
            terminal_id: "t1".into(),
            rows: Some(40),
            cols: Some(120),
            pixel_width: 800,
            pixel_height: 600,
        })
        .unwrap();
        assert!(attach.contains(r#""type":"terminal_attach""#));
        let detach = encode_json(&ClientMessage::TerminalDetach {
            terminal_id: "t1".into(),
        })
        .unwrap();
        assert!(detach.contains(r#""type":"terminal_detach""#));

        let list_reply = encode_json(&ServerMessage::TerminalList {
            terminals: vec![TerminalInfo {
                terminal_id: "t1".into(),
                cwd: "/tmp".into(),
                rows: 40,
                cols: 120,
                alive: true,
                exit_status: None,
            }],
        })
        .unwrap();
        let decoded_list: ServerMessage = decode_json(&list_reply).unwrap();
        match decoded_list {
            ServerMessage::TerminalList { terminals } => {
                assert_eq!(terminals.len(), 1);
                assert_eq!(terminals[0].terminal_id, "t1");
                assert!(terminals[0].alive);
            }
            _ => panic!("expected TerminalList"),
        }

        let exited = encode_json(&ServerMessage::TerminalExited {
            terminal_id: "term-1".into(),
            status: "exit status: 0".into(),
        })
        .unwrap();
        assert!(exited.contains(r#""type":"terminal_exited""#));
    }

    // -- Negative tests: malformed / missing / wrong-type --------------------

    #[test]
    fn malformed_json_is_rejected() {
        let bad = r#"{"type":"prompt","text":#}"#;
        let result: Result<ClientMessage, _> = decode_json(bad);
        assert!(result.is_err(), "malformed JSON must not decode");
    }

    #[test]
    fn missing_required_field_is_rejected() {
        // Prompt requires `text`. Drop it.
        let bad = r#"{"type":"prompt","attachments":[]}"#;
        let result: Result<ClientMessage, _> = decode_json(bad);
        assert!(result.is_err(), "Prompt without text must fail to decode");
    }

    #[test]
    fn wrong_type_for_known_field_is_rejected() {
        // request_id is now a String (UUID), not a number.
        // A numeric request_id must be rejected.
        let bad = r#"{"type":"permission_response","request_id":42,"decision":"allow_once"}"#;
        let result: Result<ClientMessage, _> = decode_json(bad);
        assert!(result.is_err(), "number in string field must be rejected");
    }

    #[test]
    fn unknown_variant_tag_is_rejected() {
        let bad = r#"{"type":"NoSuchMessage"}"#;
        let result: Result<ClientMessage, _> = decode_json(bad);
        assert!(result.is_err(), "unknown tag must be rejected");
    }

    #[test]
    fn unknown_server_variant_tag_is_rejected() {
        let bad = r#"{"type":"NoSuchServerEvent"}"#;
        let result: Result<ServerMessage, _> = decode_json(bad);
        assert!(result.is_err());
    }

    #[test]
    fn missing_type_tag_is_rejected() {
        // The serde `tag = "type"` attribute requires every payload to have
        // a type discriminator.
        let bad = r#"{"text":"hi"}"#;
        let result: Result<ClientMessage, _> = decode_json(bad);
        assert!(result.is_err());
    }

    // -- Wire-tag shape for every variant ------------------------------------

    #[test]
    fn every_client_variant_has_distinct_type_tag() {
        let samples: Vec<(&'static str, ClientMessage)> = vec![
            (
                "new_session",
                ClientMessage::NewSession {
                    cwd: None,
                    scratch: false,
                    client_kind: ClientKind::Unknown,
                },
            ),
            (
                "prompt",
                ClientMessage::Prompt {
                    text: "x".into(),
                    attachments: vec![],
                },
            ),
            ("cancel", ClientMessage::Cancel),
            ("guide", ClientMessage::Guide { text: "x".into() }),
            (
                "permission_response",
                ClientMessage::PermissionResponse {
                    request_id: "uuid-0".into(),
                    decision: PermissionDecision::AllowOnce,
                },
            ),
            (
                "ask_user_response",
                ClientMessage::AskUserResponse {
                    cancelled: false,
                    request_id: "uuid-0".into(),
                    answers: vec![],
                },
            ),
            (
                "slash_command",
                ClientMessage::SlashCommand {
                    command: "/help".into(),
                },
            ),
            ("ping", ClientMessage::Ping),
            ("list_projects", ClientMessage::ListProjects),
            (
                "regenerate_title",
                ClientMessage::RegenerateTitle {
                    session_id: "s1".into(),
                },
            ),
        ];
        for (expected, msg) in samples {
            let json = encode_json(&msg).unwrap();
            assert!(
                json.contains(&format!(r#""type":"{}""#, expected)),
                "tag mismatch for {}: {}",
                expected,
                json
            );
        }
    }

    // -- Converters ----------------------------------------------------------

    #[test]
    fn permission_decision_from_hooks_prompt_collapses_to_deny() {
        // Prompt is a daemon-internal decision; frontends never send it.
        // The conversion collapses it to Deny so we don't expose a value
        // the wire can't represent.
        let pd: PermissionDecision = mew_hooks::PermissionDecision::Prompt.into();
        assert_eq!(pd, PermissionDecision::Deny);
    }

    #[test]
    fn permission_decision_from_hooks_allow_once_roundtrip() {
        let pd: PermissionDecision = mew_hooks::PermissionDecision::AllowOnce.into();
        assert_eq!(pd, PermissionDecision::AllowOnce);
        let back: mew_hooks::PermissionDecision = pd.into();
        assert_eq!(back, mew_hooks::PermissionDecision::AllowOnce);
    }

    #[test]
    fn permission_decision_from_hooks_allow_session_roundtrip() {
        let pd: PermissionDecision = mew_hooks::PermissionDecision::AllowSession.into();
        assert_eq!(pd, PermissionDecision::AllowSession);
        let back: mew_hooks::PermissionDecision = pd.into();
        assert_eq!(back, mew_hooks::PermissionDecision::AllowSession);
    }

    #[test]
    fn permission_decision_from_hooks_deny_roundtrip() {
        let pd: PermissionDecision = mew_hooks::PermissionDecision::Deny.into();
        assert_eq!(pd, PermissionDecision::Deny);
        let back: mew_hooks::PermissionDecision = pd.into();
        assert_eq!(back, mew_hooks::PermissionDecision::Deny);
    }

    #[test]
    fn provider_event_to_wire_part_delta_carries_string_field() {
        use mew_provider::ProviderEvent;
        let pid = mew_message::PartId::new();
        let ev = ProviderEvent::PartDelta {
            part_id: pid,
            field: "text",
            delta: "x".into(),
        };
        let wire = provider_event_to_wire(&ev);
        match wire {
            mew_message::ProviderEventWire::PartDelta {
                part_id,
                field,
                delta,
            } => {
                assert_eq!(part_id, pid);
                assert_eq!(field, "text"); // &'static str -> String
                assert_eq!(delta, "x");
            }
            _ => panic!("wrong wire variant"),
        }
    }

    #[test]
    fn provider_event_to_wire_message_end_preserves_finish_and_cost() {
        use mew_provider::ProviderEvent;
        let ev = ProviderEvent::MessageEnd {
            finish: mew_message::Finish::Stop,
            usage: mew_message::Tokens::default(),
            cost: 0.0042,
        };
        let wire = provider_event_to_wire(&ev);
        match wire {
            mew_message::ProviderEventWire::MessageEnd { finish, cost, .. } => {
                assert_eq!(finish, mew_message::Finish::Stop);
                assert!((cost - 0.0042).abs() < f64::EPSILON);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn subagent_outcome_to_wire_preserves_failed_reason() {
        let outcome = mew_subagents::SubagentOutcome::Failed {
            reason: "boom".into(),
        };
        let wire = subagent_outcome_to_wire(&outcome);
        match wire {
            SubagentOutcome::Failed { reason } => assert_eq!(reason, "boom"),
            _ => panic!(),
        }
    }

    #[test]
    fn subagent_outcome_to_wire_preserves_completed() {
        let outcome = mew_subagents::SubagentOutcome::Completed;
        let wire = subagent_outcome_to_wire(&outcome);
        assert!(matches!(wire, SubagentOutcome::Completed));
    }

    // -- Shared-sessions wire variants ---------------------------------------

    #[test]
    fn session_state_serializes_lowercase() {
        // serde(rename_all = "lowercase") should produce "active"/"idle".
        let active = serde_json::to_string(&SessionState::Active).unwrap();
        let idle = serde_json::to_string(&SessionState::Idle).unwrap();
        assert_eq!(active, r#""active""#);
        assert_eq!(idle, r#""idle""#);
    }

    #[test]
    fn session_info_optional_fields_skip_when_none() {
        // model/provider/last_message_at use skip_serializing_if = "Option::is_none".
        let info = SessionInfo {
            session_id: "sess_xyz".into(),
            state: SessionState::Idle,
            model: None,
            provider: None,
            created_at: 0,
            last_message_at: None,
            title: None,
            summary: None,
            client_count: 0,
            cwd: None,
            scratch: false,
            workspace_path: None,
            last_turn_failed: false,
            archived: false,
            pinned: false,
            group_id: None,
            change_stats: None,
            usage: None,
            context_tokens: None,
            pending_permissions: 0,
            pending_questions: 0,
            first_message: None,
            last_message: None,
        };
        let json = encode_json(&info).unwrap();
        assert!(
            !json.contains(r#""model""#),
            "none model should be skipped: {json}"
        );
        assert!(
            !json.contains(r#""provider""#),
            "none provider should be skipped: {json}"
        );
        assert!(
            !json.contains(r#""last_message_at""#),
            "none last_message_at should be skipped: {json}"
        );
        assert!(
            !json.contains(r#""context_tokens""#),
            "none context_tokens should be skipped: {json}"
        );
        // Round-trip still decodes to None.
        let decoded = round_trip(&info);
        assert!(decoded.model.is_none());
        assert!(decoded.provider.is_none());
        assert!(decoded.last_message_at.is_none());
        assert!(decoded.context_tokens.is_none());
    }

    #[test]
    fn server_message_session_usage_changed_roundtrip() {
        let m = ServerMessage::SessionUsageChanged {
            session_id: "sess_u".into(),
            usage: SessionUsageWire {
                input_tokens: 5_000,
                output_tokens: 700,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost: 0.02,
                turns: 3,
            },
            context_tokens: Some(4_200),
        };
        match round_trip(&m) {
            ServerMessage::SessionUsageChanged {
                session_id,
                usage,
                context_tokens,
            } => {
                assert_eq!(session_id, "sess_u");
                assert_eq!(usage.input_tokens, 5_000);
                assert_eq!(usage.turns, 3);
                assert_eq!(context_tokens, Some(4_200));
            }
            _ => panic!("wrong variant"),
        }

        // context_tokens is optional on the wire: absent decodes to None.
        let json = r#"{"type":"session_usage_changed","session_id":"sess_v","usage":{"input_tokens":1,"output_tokens":2,"cache_read_tokens":0,"cache_write_tokens":0,"cost":0.0,"turns":1}}"#;
        let decoded: ServerMessage = decode_json(json).unwrap();
        match decoded {
            ServerMessage::SessionUsageChanged { context_tokens, .. } => {
                assert_eq!(context_tokens, None);
            }
            _ => panic!("wrong variant"),
        }
        let reset = ServerMessage::SessionUsageChanged {
            session_id: "sess_v".into(),
            usage: SessionUsageWire::default(),
            context_tokens: None,
        };
        let value: serde_json::Value = serde_json::from_str(&encode_json(&reset).unwrap()).unwrap();
        assert_eq!(value.get("context_tokens"), Some(&serde_json::Value::Null));
    }

    #[test]
    fn browser_page_registration_roundtrips_optional_focus_capability() {
        for focus_url in [None, Some("http://127.0.0.1:9224/focus/page-token")] {
            let mut value = serde_json::json!({
                "type": "register_browser_page",
                "session_id": "session-a",
                "page_instance": "page-a",
                "cdp_endpoint": "http://127.0.0.1:9223",
                "target_id": "target-a"
            });
            if let Some(url) = focus_url {
                value["focus_url"] = url.into();
            }
            let request: ClientMessage = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(request).unwrap(), value);
        }
    }

    #[test]
    fn browser_messages_remain_compatible_without_tab_identity() {
        let request: ClientMessage = decode_json(r#"{"type":"browser_close"}"#).unwrap();
        assert!(matches!(
            request,
            ClientMessage::BrowserClose { tab_id: None }
        ));

        let response: ServerMessage =
            decode_json(r#"{"type":"browser_state","open":false,"url":null,"title":null}"#)
                .unwrap();
        assert!(matches!(
            response,
            ServerMessage::BrowserState { tab_id: None, .. }
        ));
    }

    #[test]
    fn test_roundtrip_thinking_variant_changed_none() {
        let m = ServerMessage::ThinkingVariantChanged { variant: None };
        let j = encode_json(&m).unwrap();
        // variant=None should be skipped in serialization.
        assert!(!j.contains(r#""variant":null"#));
        match round_trip(&m) {
            ServerMessage::ThinkingVariantChanged { variant } => {
                assert!(variant.is_none());
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn model_list_preserves_optional_display_names_without_changing_identity() {
        for display_name in [Some("GPT-5.2"), None] {
            let mut json = serde_json::json!({
                "type": "model_list",
                "models": [{"id":"openai/gpt-5.2", "provider":"openai", "model":"gpt-5.2"}]
            });
            if let Some(name) = display_name {
                json["models"][0]["display_name"] = name.into();
            }
            let message: ServerMessage = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(serde_json::to_value(message).unwrap(), json);
        }
    }

    #[test]
    fn test_model_info_without_thinking_variants_skips_field() {
        let m = ModelInfo {
            id: "test/model".into(),
            provider: "test".into(),
            model: "model".into(),
            display_name: None,
            description: None,
            thinking_variants: vec![],
            thinking_budget: None,
            thinking_always_on: false,
            context_window: None,
        };
        let j = encode_json(&m).unwrap();
        // Empty vec should be skipped in serialization.
        assert!(!j.contains(r#""thinking_variants""#));
        // thinking_budget should be skipped when None.
        assert!(!j.contains(r#""thinking_budget""#));
        // thinking_always_on should be skipped when false.
        assert!(!j.contains(r#""thinking_always_on""#));
        // context_window should be skipped when None.
        assert!(!j.contains(r#""context_window""#));
    }

    #[test]
    fn test_model_info_thinking_always_on_roundtrip() {
        let m = ModelInfo {
            id: "minimax-coding-plan/MiniMax-M4".into(),
            provider: "minimax-coding-plan".into(),
            model: "MiniMax-M4".into(),
            display_name: None,
            description: None,
            thinking_variants: vec![
                ThinkingVariantInfo { name: "low".into() },
                ThinkingVariantInfo { name: "max".into() },
            ],
            thinking_budget: None,
            thinking_always_on: true,
            context_window: Some(1_000_000),
        };
        let j = encode_json(&m).unwrap();
        assert!(j.contains(r#""thinking_always_on":true"#));
        let parsed: ModelInfo = serde_json::from_str(&j).unwrap();
        assert!(parsed.thinking_always_on);
    }

    #[test]
    fn test_session_ready_permission_mode_skipped_when_absent() {
        let m = ServerMessage::SessionReady {
            session_id: "s1".into(),
            cwd: None,
            scratch: false,
            model: None,
            provider: None,
            permission_mode: None,
        };
        let j = encode_json(&m).unwrap();
        // permission_mode should be skipped from serialization when None.
        assert!(!j.contains(r#""permission_mode""#));
    }

    // -- Extension protocol tests (W3a) ------------------------------------

    #[test]
    fn test_protocol_version_rejection() {
        // An extension sending protocol_version=99 should be rejected by
        // the daemon. We simulate this by checking that the version
        // field survives round-trip and can be compared.
        let msg = ExtensionMessage::ExtensionHello {
            name: "bad-ext".into(),
            version: "0.1.0".into(),
            protocol_version: 99, // mismatch
            requested_capabilities: vec![],
            hook_subscriptions: vec![],
            event_subscriptions: vec![],
        };
        let parsed = round_trip(&msg);
        match parsed {
            ExtensionMessage::ExtensionHello {
                protocol_version, ..
            } => {
                assert_eq!(protocol_version, 99);
                assert_ne!(protocol_version, EXTENSION_PROTOCOL_VERSION);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn test_every_extension_message_variant_has_distinct_type_tag() {
        // Ensure no two ExtensionMessage variants serialize to the same
        // "type" tag, which would cause ambiguity on the wire.
        let variants = [
            ExtensionMessage::ExtensionHello {
                name: "x".into(),
                version: "1".into(),
                protocol_version: 1,
                requested_capabilities: vec![],
                hook_subscriptions: vec![],
                event_subscriptions: vec![],
            },
            ExtensionMessage::HookResponse {
                request_id: "r".into(),
                outcome: "ok".into(),
            },
            ExtensionMessage::ExtensionListSessions,
            ExtensionMessage::ExtensionAttachSession {
                session_id: "s".into(),
            },
            ExtensionMessage::ExtensionNewSession { cwd: None },
            ExtensionMessage::ExtensionPrompt {
                session_id: "s".into(),
                text: "t".into(),
            },
            ExtensionMessage::ExtensionCancel {
                session_id: "s".into(),
            },
            ExtensionMessage::ExtensionSubscribeEvents { types: vec![] },
            ExtensionMessage::ExtensionResolvePermission {
                request_id: "r".into(),
                decision: "Deny".into(),
            },
            ExtensionMessage::ExtensionHostCall(ExtensionHostCall::Notify {
                message: "m".into(),
            }),
            ExtensionMessage::ExtensionReadSessionHistory {
                session_id: "s".into(),
            },
        ];
        let mut tags: Vec<String> = variants
            .iter()
            .map(|v| {
                let json = encode_json(v).unwrap();
                let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
                parsed["type"].as_str().unwrap().to_string()
            })
            .collect();
        tags.sort();
        tags.dedup();
        assert_eq!(
            tags.len(),
            variants.len(),
            "duplicate type tags in ExtensionMessage: {:?}",
            tags
        );
    }

    #[test]
    fn test_every_daemon_message_variant_has_distinct_type_tag() {
        let variants = [
            DaemonMessage::ExtensionReady {
                granted: vec![],
                protocol_version: 1,
            },
            DaemonMessage::ExtensionRejected { reason: "x".into() },
            DaemonMessage::HookRequest {
                request_id: "r".into(),
                hook: "h".into(),
                params: serde_json::json!({}),
            },
            DaemonMessage::ExtensionEvent(Box::new(ExtensionEvent::TurnEnded {
                session_id: "s".into(),
            })),
            DaemonMessage::SessionList { sessions: vec![] },
            DaemonMessage::SessionAttached {
                session_id: "s".into(),
            },
            DaemonMessage::SessionHistory {
                session_id: "s".into(),
                messages: vec![],
            },
            DaemonMessage::HostCallResult {
                result: "ok".into(),
            },
            DaemonMessage::PermissionRequest {
                request_id: "r".into(),
                session_id: "s".into(),
                tool: "t".into(),
                input: serde_json::json!({}),
                current_decision: "Prompt".into(),
            },
            DaemonMessage::Error {
                message: "e".into(),
            },
        ];
        let mut tags: Vec<String> = variants
            .iter()
            .map(|v| {
                let json = encode_json(v).unwrap();
                let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
                parsed["type"].as_str().unwrap().to_string()
            })
            .collect();
        tags.sort();
        tags.dedup();
        assert_eq!(
            tags.len(),
            variants.len(),
            "duplicate type tags in DaemonMessage: {:?}",
            tags
        );
    }
}

#[cfg(test)]
mod automation_wire_tests {
    use super::*;

    #[test]
    fn web_search_settings_request_omits_absent_fields() {
        let encoded = encode_json(&ClientMessage::SetWebSearchSettings {
            enabled: None,
            provider: None,
            request_id: "r".into(),
        })
        .unwrap();
        assert_eq!(
            encoded,
            r#"{"type":"set_web_search_settings","request_id":"r"}"#
        );
        let decoded = decode_json::<ClientMessage>(&encoded).unwrap();
        assert!(matches!(
            decoded,
            ClientMessage::SetWebSearchSettings {
                enabled: None,
                provider: None,
                request_id
            } if request_id == "r"
        ));
    }
}

#[cfg(test)]
mod review_wire_tests {
    use super::*;

    #[test]
    fn legacy_workspace_changes_decode_without_claiming_a_session_origin() {
        let message: ServerMessage =
            decode_json(r#"{"type":"fs_changed","paths":["old.txt"]}"#).unwrap();
        assert!(
            matches!(message, ServerMessage::FsChanged { session_id, paths } if session_id.is_empty() && paths == ["old.txt"])
        );
    }

    #[test]
    fn legacy_user_message_and_activity_default_optional_flags_to_false() {
        // Legacy payloads omit optional steered/cancelled booleans and default to false.
        let legacy_user: ServerMessage =
            decode_json(r#"{"type":"user_message","text":"hi"}"#).unwrap();
        assert!(matches!(
            legacy_user,
            ServerMessage::UserMessage { steered: false, .. }
        ));
        let legacy_activity: ServerMessage = decode_json(
            r#"{"type":"session_activity_changed","session_id":"s1","activity":"idle"}"#,
        )
        .unwrap();
        assert!(matches!(
            legacy_activity,
            ServerMessage::SessionActivityChanged {
                cancelled: false,
                ..
            }
        ));
    }

    #[test]
    fn plugin_slash_command_messages_roundtrip() {
        let list_req = ClientMessage::ListPluginCommands;
        let list_json = encode_json(&list_req).unwrap();
        assert!(matches!(
            decode_json::<ClientMessage>(&list_json).unwrap(),
            ClientMessage::ListPluginCommands
        ));

        let exec_req = ClientMessage::ExecutePluginCommand {
            session_id: "sess_1".into(),
            name: "/swarm".into(),
            args: "status".into(),
            request_id: "req_1".into(),
        };
        let exec_json = encode_json(&exec_req).unwrap();
        assert!(matches!(
            decode_json::<ClientMessage>(&exec_json).unwrap(),
            ClientMessage::ExecutePluginCommand {
                session_id,
                name,
                args,
                request_id,
            } if session_id == "sess_1" && name == "/swarm" && args == "status" && request_id == "req_1"
        ));

        let list_resp = ServerMessage::PluginCommands {
            commands: vec![PluginSlashCommand {
                name: "/swarm".into(),
                description: "manage swarm".into(),
            }],
        };
        let list_resp_json = encode_json(&list_resp).unwrap();
        assert!(matches!(
            decode_json::<ServerMessage>(&list_resp_json).unwrap(),
            ServerMessage::PluginCommands { commands }
                if commands.len() == 1 && commands[0].name == "/swarm" && commands[0].description == "manage swarm"
        ));

        let exec_resp = ServerMessage::PluginCommandResult {
            session_id: "sess_1".into(),
            request_id: "req_1".into(),
            output: Some("ok".into()),
            error: None,
        };
        let exec_resp_json = encode_json(&exec_resp).unwrap();
        assert!(matches!(
            decode_json::<ServerMessage>(&exec_resp_json).unwrap(),
            ServerMessage::PluginCommandResult {
                session_id,
                request_id,
                output: Some(out),
                error: None,
            } if session_id == "sess_1" && request_id == "req_1" && out == "ok"
        ));
    }

    #[test]
    fn plugin_panel_messages_roundtrip() {
        let list_req = encode_json(&ClientMessage::ListPluginPanels).unwrap();
        assert!(matches!(
            decode_json::<ClientMessage>(&list_req).unwrap(),
            ClientMessage::ListPluginPanels
        ));

        let read_req = encode_json(&ClientMessage::ReadPluginPanel {
            extension: "swarm".into(),
            panel_id: "overview".into(),
            request_id: "r1".into(),
        })
        .unwrap();
        assert!(matches!(
            decode_json::<ClientMessage>(&read_req).unwrap(),
            ClientMessage::ReadPluginPanel { extension, panel_id, request_id }
                if extension == "swarm" && panel_id == "overview" && request_id == "r1"
        ));

        let action_req = encode_json(&ClientMessage::PluginPanelAction {
            extension: "swarm".into(),
            panel_id: "overview".into(),
            session_id: "sess_1".into(),
            request_id: "r2".into(),
            payload: serde_json::json!({"op": "post"}),
        })
        .unwrap();
        assert!(matches!(
            decode_json::<ClientMessage>(&action_req).unwrap(),
            ClientMessage::PluginPanelAction { payload, .. } if payload["op"] == "post"
        ));

        let list_resp = encode_json(&ServerMessage::PluginPanels {
            panels: vec![PluginPanelInfo {
                extension: "swarm".into(),
                panel_id: "overview".into(),
                title: "Swarm".into(),
                icon_svg: Some("<svg viewBox=\"0 0 24 24\"></svg>".into()),
                color: Some("blue".into()),
            }],
        })
        .unwrap();
        assert!(matches!(
            decode_json::<ServerMessage>(&list_resp).unwrap(),
            ServerMessage::PluginPanels { panels }
                if panels.len() == 1
                    && panels[0].title == "Swarm"
                    && panels[0].color.as_deref() == Some("blue")
                    && panels[0].icon_svg.as_deref().is_some_and(|s| s.starts_with("<svg"))
        ));

        let content_resp = encode_json(&ServerMessage::PluginPanelContent {
            extension: "swarm".into(),
            panel_id: "overview".into(),
            request_id: "r1".into(),
            html: Some("<div>hi</div>".into()),
            error: None,
        })
        .unwrap();
        assert!(matches!(
            decode_json::<ServerMessage>(&content_resp).unwrap(),
            ServerMessage::PluginPanelContent { html: Some(h), .. } if h == "<div>hi</div>"
        ));

        let action_resp = encode_json(&ServerMessage::PluginPanelActionResult {
            extension: "swarm".into(),
            panel_id: "overview".into(),
            request_id: "r2".into(),
            result: Some(serde_json::json!({"ok": true})),
            error: None,
        })
        .unwrap();
        assert!(matches!(
            decode_json::<ServerMessage>(&action_resp).unwrap(),
            ServerMessage::PluginPanelActionResult { result: Some(r), .. } if r["ok"] == true
        ));

        let event_msg = encode_json(&ServerMessage::PluginPanelEvent {
            extension: "swarm".into(),
            panel_id: "overview".into(),
            session_id: None,
            payload: serde_json::json!({"count": 3}),
        })
        .unwrap();
        assert!(matches!(
            decode_json::<ServerMessage>(&event_msg).unwrap(),
            ServerMessage::PluginPanelEvent { payload, .. } if payload["count"] == 3
        ));

        let open_msg = encode_json(&ServerMessage::PluginPanelOpen {
            extension: "swarm".into(),
            panel_id: "overview".into(),
            session_id: Some("sess_1".into()),
            title: Some("Swarm".into()),
        })
        .unwrap();
        assert!(matches!(
            decode_json::<ServerMessage>(&open_msg).unwrap(),
            ServerMessage::PluginPanelOpen { title: Some(t), .. } if t == "Swarm"
        ));
    }
}
