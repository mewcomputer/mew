//! Event types and listener trait for the mobile core.
//!
//! `CoreEvent` is app-vocabulary (sessions, turns, requests), not
//! wire-vocabulary. Swift never sees `ClientMessage`/`ServerMessage` JSON.

/// A permission decision from the user (mirrors `mew_protocol::PermissionDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Decision {
    AllowOnce,
    AllowSession,
    Deny,
}

/// Events emitted by the mobile core to the Swift layer.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum CoreEvent {
    /// Daemon connection status changed.
    DaemonStatusChanged {
        daemon: String,
        status: DaemonStatus,
    },

    AutomationSettings {
        daemon: String,
        settings: crate::state::AutomationSettings,
    },

    AutoSummaryChanged {
        daemon: String,
        enabled: bool,
    },

    DaemonManagementSettings {
        daemon: String,
        request_id: Option<String>,
        settings: DaemonManagementSettings,
    },
    DaemonManagementFailed {
        daemon: String,
        request_id: String,
        message: String,
    },

    /// Full or updated session list for a daemon.
    SessionList {
        daemon: String,
        sessions: Vec<SessionSummary>,
    },

    /// Project list for a daemon (response to list_projects).
    ProjectList {
        daemon: String,
        projects: Vec<ProjectInfo>,
    },

    /// Directory listing (response to list_dir).
    DirListing {
        daemon: String,
        session_id: String,
        path: String,
        entries: Vec<DirEntry>,
    },

    /// Bounded workspace file preview (response to read_file_preview).
    FilePreviewLoaded {
        daemon: String,
        session_id: String,
        path: String,
        content: String,
        truncated: bool,
        language: Option<String>,
    },

    /// Workspace file preview error (response to read_file_preview).
    FilePreviewFailed {
        daemon: String,
        session_id: String,
        path: String,
        error: String,
    },

    /// Binary workspace file payload (response to read_file_bytes).
    FileBytesLoaded {
        daemon: String,
        request_id: String,
        session_id: String,
        path: String,
        mime: String,
        data_base64: String,
        size: u64,
        error: Option<String>,
    },

    /// A staged artifact file finished loading from the daemon.
    ArtifactFileLoaded {
        daemon: String,
        request_id: String,
        mime: String,
        data_base64: String,
        error: Option<String>,
    },

    /// Fresh workspace changes, scoped to the originating review request.
    ReviewLoaded {
        daemon: String,
        session_id: String,
        request_id: String,
        files: Vec<ReviewFile>,
    },

    ReviewFailed {
        daemon: String,
        session_id: String,
        request_id: String,
        message: String,
    },

    /// The daemon acknowledged a new-session command from this client.
    SessionCreated {
        daemon: String,
        session_id: String,
    },

    SessionCreationFailed {
        daemon: String,
        message: String,
    },

    SessionAttachmentFailed {
        daemon: String,
        session_id: String,
        message: String,
    },

    /// An attachment was acknowledged; discard cached required actions before replay.
    SessionReady {
        daemon: String,
        session_id: String,
    },

    /// Session history was loaded. Swift should pull `snapshot()`.
    SessionReloaded {
        daemon: String,
        session_id: String,
    },

    /// Older messages were prepended without restarting session attachment.
    HistoryExtended {
        daemon: String,
        session_id: String,
    },

    ActivityUpdated {
        daemon: String,
        session_id: String,
        subagents: Vec<crate::activity::WorkerInfo>,
        jobs: Vec<crate::activity::BackgroundJob>,
    },

    WorkerHistoryLoaded {
        daemon: String,
        session_id: String,
        child_session_id: String,
        request_id: String,
        messages: Vec<crate::state::ChatMessage>,
        error: Option<String>,
    },

    JobOutputLoaded {
        daemon: String,
        session_id: String,
        job_id: String,
        request_id: String,
        offset: u64,
        next_offset: u64,
        output: String,
        done: bool,
        incomplete: bool,
    },

    JobOutputFailed {
        daemon: String,
        session_id: String,
        job_id: String,
        request_id: String,
        message: String,
    },

    /// Streaming text delta for a part. Coalesced in Rust before FFI.
    TextDelta {
        daemon: String,
        session_id: String,
        part_id: String,
        delta: String,
    },

    /// A part's state was updated (tool state, reasoning, errors).
    PartUpdated {
        daemon: String,
        session_id: String,
        part_id: String,
        part_kind: String,
        state: Option<String>,
    },

    /// The daemon's activity state for a session changed.
    SessionActivityChanged {
        daemon: String,
        session_id: String,
        running: bool,
        cancelled: bool,
    },

    /// Context compaction started or finished for a session.
    SessionCompacting {
        daemon: String,
        session_id: String,
        active: bool,
        removed: Option<u32>,
        summary: Option<String>,
    },

    /// Provider retry wait state during a running turn.
    RetryWait {
        daemon: String,
        session_id: String,
        attempt: u32,
        max_attempts: u32,
        delay_secs: u64,
        reason: String,
    },

    /// One provider message ended; tools or further messages may still follow.
    ProviderMessageEnded {
        daemon: String,
        session_id: String,
        input_tokens: u64,
        output_tokens: u64,
        cost: f64,
        failed: bool,
        manifest: Option<crate::state::MobileTurnManifest>,
    },

    /// A subagent finished executing. Carries manifests from the child
    /// agent's turns so the UI can show context usage.
    SubagentEnd {
        daemon: String,
        parent_call_id: String,
        child_session_id: String,
        outcome: String,
        manifests: Vec<crate::state::MobileTurnManifest>,
    },

    /// A permission request from the agent.
    PermissionRequested {
        daemon: String,
        session_id: String,
        request_id: String,
        tool_name: String,
        input: String,
    },

    /// An ask-user request from the agent.
    AskUserRequested {
        subagent: Option<crate::state::SubagentQuestionSource>,
        daemon: String,
        session_id: String,
        request_id: String,
        call_id: String,
        questions: Vec<String>,
    },

    /// A goal proposal from the agent (`propose_goal`). The UI should present
    /// the objective for user approval and call `respond_to_goal`.
    GoalProposed {
        daemon: String,
        session_id: String,
        request_id: String,
        call_id: String,
        objective: String,
    },

    /// A request was resolved (by this device or another). Dismiss the sheet.
    RequestResolved {
        daemon: String,
        request_id: String,
    },

    /// Cross-session alert from the daemon.
    Alert {
        daemon: String,
        session_id: String,
        kind: String,
        title: String,
        detail: Option<String>,
    },

    /// Attention count changed for a session.
    AttentionChanged {
        daemon: String,
        session_id: String,
        pending_permissions: u32,
        pending_questions: u32,
    },

    /// Todo list updated for a session.
    TodosUpdated {
        daemon: String,
        session_id: String,
        todos: Vec<TodoItem>,
    },

    /// Permission mode changed (via cross-device or local action).
    PermissionModeChanged {
        daemon: String,
        mode: String,
    },

    /// Model was switched (via cross-device or local action).
    ModelSwitched {
        daemon: String,
        provider: String,
        model: String,
    },

    /// Thinking variant changed.
    ThinkingVariantChanged {
        daemon: String,
        variant: Option<String>,
    },

    /// Available models from the daemon.
    ModelList {
        daemon: String,
        models: Vec<ModelSummary>,
    },

    /// Slash command result text.
    SlashResult {
        daemon: String,
        session_id: String,
        text: String,
    },

    /// Daemon version from Pong.
    DaemonVersion {
        daemon: String,
        version: String,
    },

    /// Available personas from the daemon.
    PersonaList {
        daemon: String,
        personas: Vec<PersonaInfo>,
    },

    /// Available skills and subagents for the attached session.
    MentionCandidates {
        daemon: String,
        skills: Vec<MentionCandidate>,
        subagents: Vec<MentionCandidate>,
    },

    /// Persona was switched (via user action, cross-device, or tool call).
    PersonaSwitched {
        daemon: String,
        name: String,
    },

    /// Server-side queued follow-up / steer messages changed for a session.
    QueueChanged {
        daemon: String,
        session_id: String,
        items: Vec<MobileQueuedMessage>,
    },

    /// Full list of session groups for a daemon (from `GroupList` or `GroupsChanged`).
    GroupsUpdated {
        daemon: String,
        groups: Vec<GroupInfo>,
    },

    /// Session archive/pin/group metadata changed.
    SessionMetaChanged {
        daemon: String,
        session_id: String,
        archived: bool,
        pinned: bool,
        group_id: Option<String>,
    },

    /// A Python cell started a nested tool call.
    NestedToolStarted {
        daemon: String,
        session_id: String,
        parent_call_id: String,
        call_id: String,
        tool_name: String,
        input: String,
    },

    /// A Python cell finished a nested tool call.
    NestedToolEnded {
        daemon: String,
        session_id: String,
        parent_call_id: String,
        call_id: String,
        success: bool,
        error: Option<String>,
        output_bytes: Option<u64>,
    },

    /// Flagged files changed for a session.
    FlaggedFilesUpdated {
        daemon: String,
        session_id: String,
        files: Vec<FlaggedFileInfo>,
    },

    /// Native PTY terminal opened or attached for this daemon connection.
    TerminalOpened {
        daemon: String,
        terminal_id: String,
        cwd: Option<String>,
        rows: u16,
        cols: u16,
    },

    /// Raw UTF-8/ANSI bytes emitted by a terminal shell.
    TerminalOutput {
        daemon: String,
        terminal_id: String,
        bytes: Vec<u8>,
    },

    /// Snapshot of live daemon-owned terminals.
    TerminalList {
        daemon: String,
        terminals: Vec<TerminalSummary>,
    },

    /// Terminal shell exited.
    TerminalExited {
        daemon: String,
        terminal_id: String,
        status: String,
    },

    /// Terminal operation error.
    TerminalError {
        daemon: String,
        terminal_id: Option<String>,
        message: String,
    },
}

/// Summary metadata for a live daemon-owned terminal session.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TerminalSummary {
    pub terminal_id: String,
    pub cwd: String,
    pub rows: u16,
    pub cols: u16,
    pub alive: bool,
    pub exit_status: Option<String>,
}

/// A session organization group on the daemon.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GroupInfo {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub order: u32,
}

/// A file flagged by the agent for review.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FlaggedFileInfo {
    pub path: String,
    pub reason: Option<String>,
}

/// A nested tool call executed inside a Python tool cell.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NestedToolCallInfo {
    pub parent_call_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub input: String,
    pub state: String,
    pub error: Option<String>,
    pub output_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileQueuedMessage {
    pub id: String,
    pub text: String,
    pub steer: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ReviewFile {
    pub path: String,
    pub old_path: Option<String>,
    pub status: ReviewFileStatus,
    pub hunks: Vec<ReviewHunk>,
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct DaemonManagementSettings {
    pub defaults: Option<NewChatDefaults>,
    pub devices: Option<Vec<PairedDevice>>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct NewChatDefaults {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub persona: Option<String>,
    pub thinking_variant: Option<String>,
    pub permission_mode: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    pub node_id: String,
    pub scope: Option<String>,
    pub paired_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReviewFileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Unchanged,
    Binary,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ReviewHunk {
    pub old_start: u64,
    pub old_count: u64,
    pub new_start: u64,
    pub new_count: u64,
    pub lines: Vec<ReviewLine>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ReviewLine {
    pub kind: ReviewLineKind,
    pub old_line: Option<u64>,
    pub new_line: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReviewLineKind {
    Context,
    Addition,
    Deletion,
}

/// Connection status for a daemon.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DaemonStatus {
    Disconnected,
    Connecting,
    Connected,
    /// Backing off before reconnect attempt N.
    ///
    /// `error` carries the human-readable reason for the most recent
    /// failure so the UI can surface it instead of a generic "retrying"
    /// string. Empty when no specific reason is available.
    Backoff {
        attempt: u32,
        error: String,
    },
    /// Pairing was lost (NodeId changed or unauthorized).
    PairedLost,
}

/// Summary of a session for the session rail.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SessionSummary {
    pub session_id: String,
    pub title: String,
    pub state: String,
    pub archived: bool,
    pub pinned: bool,
    pub pending_permissions: u32,
    pub pending_questions: u32,
    pub usage_cost: f64,
    pub cwd: Option<String>,
    pub scratch: bool,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub created_at: i64,
    pub last_message_at: Option<i64>,
    pub last_turn_failed: bool,
    pub group_id: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub turns: u32,
    /// Current context occupancy (latest request's prompt size), if known.
    pub context_tokens: Option<u64>,
}

/// A known project directory, returned by `list_projects`.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ProjectInfo {
    pub path: String,
    pub display_name: String,
    pub session_count: u32,
    pub last_used_at: Option<i64>,
}

/// One entry in a directory listing (response to list_dir).
#[derive(Debug, Clone, uniffi::Record)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: Option<u64>,
}

/// Summary of an available model.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ModelSummary {
    pub id: String,
    pub provider: String,
    pub model: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub context_window: Option<i64>,
    pub thinking_variants: Vec<String>,
}

/// A skill or subagent definition offered by the inline @ picker.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MentionCandidate {
    pub name: String,
    pub description: String,
}

/// A file or data-URL attachment included with a prompt.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PromptAttachment {
    pub path: String,
    pub mime: Option<String>,
}

/// A todo item from the agent's todo list.
/// Uses u64 for id/depends_on to match the protocol's `usize` without narrowing.
#[derive(Debug, Clone, uniffi::Record)]
pub struct TodoItem {
    pub id: u64,
    pub content: String,
    pub status: String,
    pub depends_on: Vec<u64>,
}

/// Info about an available persona.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PersonaInfo {
    pub name: String,
    pub description: String,
    pub color: Option<String>,
    pub active: bool,
}

/// Callback trait implemented by the Swift layer.
#[uniffi::export(with_foreign)]
pub trait CoreListener: Send + Sync {
    fn on_event(&self, event: CoreEvent);
}
