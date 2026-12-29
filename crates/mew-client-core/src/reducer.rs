//! Deterministic daemon-message reducer used by platform clients.

use mew_message::{AssistantMeta, Message, Part, PartId, ProviderEventWire, Role, Time, ToolState};
use mew_protocol::{
    AlertKind, ClientKind, ClientMessage, DirEntry, FlaggedFileWire, GroupInfo, ModelInfo,
    PermissionDecision, PersonaInfo, ProjectInfo, Question, RemoteScope, ServerMessage,
    SessionInfo, SessionUsageWire, Todo,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};
use ulid::Ulid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Connected,
    Backoff { attempt: u32, error: String },
}

#[derive(Debug, Clone)]
pub struct ClientSession {
    pub session_id: String,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub permission_mode: Option<String>,
    pub messages: Vec<Message>,
    pub running: bool,
    pub usage: SessionUsageWire,
    /// Current context occupancy (latest request's prompt size), if known.
    pub context_tokens: Option<u64>,
    pub subagents: Vec<SubagentEntry>,
    pub jobs: Vec<JobEntry>,
    pub retry: Option<ProviderRetry>,
    pub todos: Vec<Todo>,
    pub flagged_files: Vec<FlaggedFileWire>,
    pub pending_actions: Vec<PendingAction>,
    pub last_sent_prompt: Option<String>,
    pub streaming_part_id: Option<PartId>,
    pub streaming_text: String,
    /// Cursor for loading older messages from the session history.
    pub history_before: Option<usize>,
}

impl ClientSession {
    /// Presentation metadata without transcript or accumulated streaming text.
    pub fn ui_metadata_snapshot(&self) -> Self {
        Self {
            session_id: self.session_id.clone(),
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            provider: self.provider.clone(),
            permission_mode: self.permission_mode.clone(),
            messages: Vec::new(),
            running: self.running,
            usage: self.usage.clone(),
            context_tokens: self.context_tokens,
            subagents: self.subagents.clone(),
            jobs: self.jobs.clone(),
            retry: self.retry.clone(),
            todos: self.todos.clone(),
            flagged_files: self.flagged_files.clone(),
            pending_actions: self.pending_actions.clone(),
            last_sent_prompt: self.last_sent_prompt.clone(),
            streaming_part_id: self.streaming_part_id,
            streaming_text: String::new(),
            history_before: self.history_before,
        }
    }

    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            cwd: None,
            model: None,
            provider: None,
            permission_mode: None,
            messages: Vec::new(),
            running: false,
            usage: SessionUsageWire::default(),
            context_tokens: None,
            subagents: Vec::new(),
            jobs: Vec::new(),
            retry: None,
            todos: Vec::new(),
            flagged_files: Vec::new(),
            pending_actions: Vec::new(),
            last_sent_prompt: None,
            streaming_part_id: None,
            streaming_text: String::new(),
            history_before: None,
        }
    }

    /// Apply provider events to one session without requiring a platform
    /// client to own the daemon-wide reducer.
    pub fn apply_provider_event(&mut self, event: ProviderEventWire) -> Vec<SessionEvent> {
        // Keep the daemon-wide reducer as the behavioral source of truth while
        // this API is introduced. The temporary projection is intentionally
        // private to the core and can be removed once all adapters consume the
        // session reducer directly.
        let session_id = self.session_id.clone();
        let mut state = ClientState {
            attached_session: Some(session_id.clone()),
            ..ClientState::default()
        };
        state.sessions.insert(session_id.clone(), self.clone());
        let events = state.apply_provider_event(event);
        *self = state
            .sessions
            .remove(&session_id)
            .expect("projected client session");
        events
            .into_iter()
            .filter_map(|event| match event {
                ClientEvent::MessageChanged { .. } => Some(SessionEvent::MessageChanged),
                ClientEvent::TextDelta { part_id, delta, .. } => {
                    Some(SessionEvent::TextDelta { part_id, delta })
                }
                ClientEvent::ProviderMessageEnded {
                    cost,
                    input_tokens,
                    output_tokens,
                    ..
                } => Some(SessionEvent::ProviderMessageEnded {
                    cost,
                    input_tokens,
                    output_tokens,
                }),
                ClientEvent::Error(message) | ClientEvent::TurnError { message, .. } => {
                    Some(SessionEvent::Error(message))
                }
                ClientEvent::RetryWait { retry, .. } => Some(SessionEvent::RetryWait(retry)),
                ClientEvent::ProviderPartEnded { part_id, .. } => {
                    Some(SessionEvent::PartEnded { part_id })
                }
                _ => None,
            })
            .collect()
    }

    pub fn record_prompt(&mut self, text: String) {
        self.last_sent_prompt = Some(text.clone());
        let session_id = Ulid::from_string(&self.session_id).unwrap_or_else(|_| Ulid::new());
        let message_id = Ulid::new();
        let part_id = Ulid::new();
        self.messages.push(Message {
            id: message_id,
            session_id,
            role: Role::User,
            parts: vec![Part::Text(mew_message::TextPart {
                base: mew_message::PartBase {
                    id: part_id,
                    message_id,
                    session_id,
                },
                text,
                synthetic: false,
            })],
            time: Time {
                created: now_millis(),
                completed: None,
            },
            assistant: None,
        });
    }
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    MessageChanged,
    TextDelta {
        part_id: PartId,
        delta: String,
    },
    ProviderMessageEnded {
        cost: f64,
        input_tokens: u32,
        output_tokens: u32,
    },
    Error(String),
    RetryWait(ProviderRetry),
    PartEnded {
        part_id: PartId,
    },
}

pub use mew_protocol::JobActivity as JobEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRetry {
    pub attempt: u32,
    pub max_attempts: u32,
    pub delay_secs: u64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActionKind {
    Permission {
        tool_name: String,
        input: serde_json::Value,
    },
    WorkspacePermission {
        path: String,
    },
    AskUser {
        subagent: Option<mew_protocol::SubagentQuestionSource>,
        call_id: String,
        questions: Vec<Question>,
    },
    GoalApproval {
        call_id: String,
        objective: String,
    },
    SubagentPermission {
        parent_call_id: String,
        tool_name: String,
        input: serde_json::Value,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingAction {
    pub request_id: String,
    pub kind: ActionKind,
}

pub use mew_protocol::SubagentActivity as SubagentEntry;

/// One other client attached to the same session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceEntry {
    pub client_id: u64,
    pub client_kind: ClientKind,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserState {
    pub open: bool,
    pub url: Option<String>,
    pub title: Option<String>,
    pub tab_id: Option<String>,
    pub snapshot: Option<String>,
    pub screenshot: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ClientEvent {
    ActivitySnapshot {
        session_id: String,
    },
    UserMessage {
        session_id: String,
        request_id: Option<String>,
        message_id: mew_message::MessageId,
    },
    PromptReceipt {
        session_id: String,
        request_id: String,
        status: mew_protocol::PromptStatus,
        message: Option<String>,
    },
    ConnectionChanged(ConnectionStatus),
    RemoteReady(RemoteScope),
    SessionReady {
        session_id: String,
    },
    SessionCleared {
        session_id: String,
    },
    SessionListChanged,
    /// Authoritative turn outcome, independent of session attachment.
    SessionOutcome {
        session_id: String,
        outcome: TurnOutcome,
    },
    SessionActivityChanged {
        session_id: String,
        running: bool,
    },
    ProjectListChanged,
    GroupsChanged,
    SessionMetaChanged {
        session_id: String,
    },
    ModelListChanged,
    MentionCandidatesChanged,
    PluginCommandsChanged,
    PluginCommandResult {
        session_id: String,
        request_id: String,
        output: Option<String>,
        error: Option<String>,
    },
    PersonaListChanged,
    SubagentsChanged {
        session_id: String,
    },
    SubagentStarted {
        session_id: String,
        parent_call_id: String,
        child_session_id: String,
        name: String,
        display_name: Option<String>,
    },
    SubagentStatus {
        session_id: String,
        parent_call_id: String,
        tool_name: String,
        message: String,
    },
    SubagentEnded {
        session_id: String,
        parent_call_id: String,
        child_session_id: String,
        outcome: mew_protocol::SubagentOutcome,
        manifests: Vec<mew_message::TurnManifest>,
    },
    JobUpdated {
        session_id: String,
        job: JobEntry,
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
    RetryWait {
        session_id: String,
        retry: ProviderRetry,
    },
    TodosChanged {
        session_id: String,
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
    SubagentHistory {
        session_id: String,
        child_session_id: String,
        request_id: String,
        messages: Vec<Message>,
        error: Option<String>,
    },
    FlaggedFilesChanged {
        session_id: String,
    },
    PresenceChanged,
    UsageChanged {
        session_id: String,
    },
    FileTreeChanged,
    WorkspaceChanged {
        session_id: String,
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
    SessionHistoryLoaded {
        session_id: String,
    },
    SessionHistoryPageLoaded {
        session_id: String,
        replace: bool,
    },
    PermissionModeChanged {
        mode: String,
    },
    MessageChanged {
        session_id: String,
    },
    PartUpdated {
        session_id: String,
        part_id: PartId,
        part: Box<Part>,
    },
    TextDelta {
        session_id: String,
        part_id: PartId,
        delta: String,
    },
    ToolProgress {
        session_id: String,
        call_id: String,
        chunk: String,
    },
    NestedToolStart {
        session_id: String,
        parent_call_id: String,
        call_id: String,
        tool_name: String,
        input: serde_json::Value,
    },
    NestedToolEnd {
        session_id: String,
        parent_call_id: String,
        call_id: String,
        success: bool,
        error: Option<String>,
        output_bytes: Option<usize>,
    },
    ProviderMessageEnded {
        session_id: String,
        cost: f64,
        input_tokens: u32,
        output_tokens: u32,
    },
    ProviderPartEnded {
        session_id: String,
        part_id: PartId,
    },
    RequiredActionChanged {
        session_id: String,
        request_id: String,
    },
    RequestResolved {
        request_id: String,
    },
    TerminalOpened {
        terminal_id: String,
    },
    TerminalOutput {
        terminal_id: String,
        bytes: Vec<u8>,
    },
    TerminalExited {
        terminal_id: String,
        status: String,
    },
    TerminalError {
        terminal_id: Option<String>,
        message: String,
    },
    BrowserStateChanged {
        open: bool,
        url: Option<String>,
        title: Option<String>,
        tab_id: Option<String>,
    },
    BrowserSnapshot {
        snapshot: String,
        url: String,
        title: String,
        tab_id: Option<String>,
    },
    BrowserScreenshot {
        data: String,
        url: String,
        tab_id: Option<String>,
    },
    BrowserError {
        message: String,
        tab_id: Option<String>,
    },
    BrowserPageRegistration {
        session_id: String,
        page_instance: String,
        error: Option<String>,
    },
    TurnError {
        session_id: String,
        message: String,
    },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    Failed { detail: Option<String> },
}

#[derive(Debug, Default, Clone)]
pub struct ClientState {
    pub connection: Option<ConnectionStatus>,
    pub remote_scope: Option<RemoteScope>,
    pub daemon_version: Option<String>,
    pub attached_session: Option<String>,
    pub sessions: BTreeMap<String, ClientSession>,
    pub session_list: Vec<SessionInfo>,
    pub session_titles: BTreeMap<String, String>,
    pub session_turn_outcomes: BTreeMap<String, TurnOutcome>,
    pub unread_completions: BTreeSet<String>,
    pub session_attention: BTreeMap<String, (u32, u32)>,
    pub groups: Vec<GroupInfo>,
    pub projects: Vec<ProjectInfo>,
    pub models: Vec<ModelInfo>,
    /// Candidates for the inline @ picker, populated on request.
    pub mention_skills: Vec<mew_protocol::MentionCandidate>,
    pub mention_subagents: Vec<mew_protocol::MentionCandidate>,
    pub plugin_commands: Vec<mew_protocol::PluginSlashCommand>,
    pub current_model: Option<String>,
    pub current_provider: Option<String>,
    pub thinking_variant: Option<String>,
    pub permission_mode: Option<String>,
    pub current_persona: Option<String>,
    pub personas: Vec<PersonaInfo>,
    pub browser: BrowserState,
    pub presence: Vec<PresenceEntry>,
    pub dir_listing_session_id: Option<String>,
    pub dir_listing_path: Option<String>,
    pub dir_listing: Vec<DirEntry>,
}

impl ClientState {
    /// Build the state needed by a presentation client without cloning idle
    /// sessions that are not visible in the current session.
    pub fn ui_snapshot(&self) -> Self {
        let mut snapshot = self.ui_metadata_snapshot();
        if let Some(session_id) = &self.attached_session {
            if let Some(session) = self.sessions.get(session_id) {
                snapshot
                    .sessions
                    .insert(session_id.clone(), session.clone());
            }
        }
        snapshot
    }

    /// Build the presentation state that excludes message history. Streaming
    /// deltas are applied incrementally by the presentation layer.
    pub fn ui_metadata_snapshot(&self) -> Self {
        Self {
            connection: self.connection.clone(),
            remote_scope: self.remote_scope,
            daemon_version: self.daemon_version.clone(),
            attached_session: self.attached_session.clone(),
            sessions: BTreeMap::new(),
            session_list: self.session_list.clone(),
            session_titles: self.session_titles.clone(),
            session_turn_outcomes: self.session_turn_outcomes.clone(),
            unread_completions: self.unread_completions.clone(),
            session_attention: self.session_attention.clone(),
            groups: self.groups.clone(),
            projects: self.projects.clone(),
            models: self.models.clone(),
            mention_skills: self.mention_skills.clone(),
            mention_subagents: self.mention_subagents.clone(),
            plugin_commands: self.plugin_commands.clone(),
            current_model: self.current_model.clone(),
            current_provider: self.current_provider.clone(),
            thinking_variant: self.thinking_variant.clone(),
            permission_mode: self.permission_mode.clone(),
            current_persona: self.current_persona.clone(),
            personas: self.personas.clone(),
            browser: self.browser.clone(),
            presence: self.presence.clone(),
            dir_listing_session_id: self.dir_listing_session_id.clone(),
            dir_listing_path: self.dir_listing_path.clone(),
            dir_listing: self.dir_listing.clone(),
        }
    }

    pub fn set_connection_status(&mut self, status: ConnectionStatus) -> ClientEvent {
        self.connection = Some(status.clone());
        ClientEvent::ConnectionChanged(status)
    }

    pub fn session(&self, session_id: &str) -> Option<&ClientSession> {
        self.sessions.get(session_id)
    }

    pub fn usage(&self, session_id: &str) -> Option<&SessionUsageWire> {
        self.sessions.get(session_id).map(|session| &session.usage)
    }

    pub fn session_mut(&mut self, session_id: &str) -> &mut ClientSession {
        self.sessions
            .entry(session_id.to_string())
            .or_insert_with(|| ClientSession::new(session_id.to_string()))
    }

    /// Record a prompt before sending it. A later UserMessage echo is matched
    /// and consumed instead of duplicating the message in the transcript.
    pub fn record_prompt(&mut self, session_id: &str, text: String) {
        self.session_mut(session_id).record_prompt(text);
    }

    pub fn apply_server_message(&mut self, message: ServerMessage) -> Vec<ClientEvent> {
        match message {
            ServerMessage::PromptReceipt {
                session_id,
                request_id,
                status,
                message,
            } => {
                vec![ClientEvent::PromptReceipt {
                    session_id,
                    request_id,
                    status,
                    message,
                }]
            }
            ServerMessage::RemoteReady { scope } => {
                self.remote_scope = Some(scope);
                vec![ClientEvent::RemoteReady(scope)]
            }
            ServerMessage::Pong { version, .. } => {
                self.daemon_version = Some(version);
                Vec::new()
            }
            ServerMessage::SessionReady {
                session_id,
                cwd,
                scratch: _,
                model,
                provider,
                permission_mode,
            } => {
                self.attached_session = Some(session_id.clone());
                self.unread_completions.remove(&session_id);
                let session = self.session_mut(&session_id);
                session.cwd = cwd;
                session.model = model.clone();
                session.provider = provider.clone();
                session.permission_mode = permission_mode.clone();
                session.pending_actions.clear();
                self.current_model = model;
                self.current_provider = provider;
                self.permission_mode = permission_mode;
                self.presence.clear();
                vec![ClientEvent::SessionReady { session_id }]
            }
            ServerMessage::SessionList { mut sessions } => {
                for session in &mut sessions {
                    if let Some(&(permissions, questions)) =
                        self.session_attention.get(&session.session_id)
                    {
                        session.pending_permissions = permissions;
                        session.pending_questions = questions;
                    }
                }
                sessions.sort_by(|a, b| {
                    b.last_message_at
                        .unwrap_or(b.created_at)
                        .cmp(&a.last_message_at.unwrap_or(a.created_at))
                        .then_with(|| a.session_id.cmp(&b.session_id))
                });
                // Titles otherwise only arrive as change broadcasts; seeding
                // them from the list keeps a restarted client showing the
                // persisted title instead of a first-message fallback.
                for session in &sessions {
                    if let Some(title) = &session.title {
                        self.session_titles
                            .insert(session.session_id.clone(), title.clone());
                    }
                }
                self.session_list = sessions;
                vec![ClientEvent::SessionListChanged]
            }
            ServerMessage::GroupList { groups } | ServerMessage::GroupsChanged { groups } => {
                self.groups = groups;
                vec![ClientEvent::GroupsChanged]
            }
            ServerMessage::SessionTitleChanged { session_id, title } => {
                self.session_titles.insert(session_id, title);
                vec![ClientEvent::SessionListChanged]
            }
            ServerMessage::SessionAlert {
                session_id,
                kind,
                detail,
                ..
            } => {
                let outcome = match kind {
                    AlertKind::TurnComplete => {
                        if self.attached_session.as_deref() == Some(&session_id) {
                            self.unread_completions.remove(&session_id);
                        } else {
                            self.unread_completions.insert(session_id.clone());
                        }
                        TurnOutcome::Completed
                    }
                    AlertKind::TurnFailed => {
                        if self.attached_session.as_deref() == Some(&session_id) {
                            self.unread_completions.remove(&session_id);
                        } else {
                            self.unread_completions.insert(session_id.clone());
                        }
                        let detail = detail.or_else(|| {
                            match self.session_turn_outcomes.remove(&session_id) {
                                Some(TurnOutcome::Failed { detail }) => detail,
                                _ => None,
                            }
                        });
                        TurnOutcome::Failed { detail }
                    }
                    AlertKind::PermissionNeeded | AlertKind::InputNeeded => return Vec::new(),
                };
                self.session_turn_outcomes
                    .insert(session_id.clone(), outcome.clone());
                vec![
                    ClientEvent::SessionOutcome {
                        session_id,
                        outcome,
                    },
                    ClientEvent::SessionListChanged,
                ]
            }
            ServerMessage::SessionSummaryChanged {
                session_id,
                summary,
            } => {
                if let Some(session) = self
                    .session_list
                    .iter_mut()
                    .find(|session| session.session_id == session_id)
                {
                    session.summary = Some(summary);
                }
                vec![ClientEvent::SessionListChanged]
            }
            ServerMessage::SessionActivityChanged {
                session_id,
                activity,
                ..
            } => {
                if let Some(session) = self
                    .session_list
                    .iter_mut()
                    .find(|session| session.session_id == session_id)
                {
                    session.state = activity;
                }
                let running = activity == mew_protocol::SessionState::Running;
                if running {
                    self.unread_completions.remove(&session_id);
                    self.session_turn_outcomes.remove(&session_id);
                }
                let session = self.session_mut(&session_id);
                session.running = running;
                if !running {
                    session.streaming_part_id = None;
                    session.streaming_text.clear();
                    session.retry = None;
                }
                vec![
                    ClientEvent::SessionListChanged,
                    ClientEvent::SessionActivityChanged {
                        session_id,
                        running,
                    },
                ]
            }
            ServerMessage::SessionStatsChanged {
                session_id,
                added,
                removed,
                ..
            } => {
                if let Some(session) = self
                    .session_list
                    .iter_mut()
                    .find(|session| session.session_id == session_id)
                {
                    let stats = session
                        .change_stats
                        .get_or_insert_with(mew_session::ChangeStats::default);
                    stats.added = added;
                    stats.removed = removed;
                }
                vec![ClientEvent::SessionListChanged]
            }
            ServerMessage::SessionAttentionChanged {
                session_id,
                pending_permissions,
                pending_questions,
            } => {
                self.session_attention
                    .insert(session_id.clone(), (pending_permissions, pending_questions));
                if let Some(session) = self
                    .session_list
                    .iter_mut()
                    .find(|session| session.session_id == session_id)
                {
                    session.pending_permissions = pending_permissions;
                    session.pending_questions = pending_questions;
                }
                vec![ClientEvent::SessionListChanged]
            }
            ServerMessage::FlaggedFilesChanged { session_id, files } => {
                self.session_mut(&session_id).flagged_files = files;
                vec![ClientEvent::FlaggedFilesChanged { session_id }]
            }
            ServerMessage::SessionMetaChanged {
                session_id,
                archived,
                pinned,
                group_id,
            } => {
                if let Some(session) = self
                    .session_list
                    .iter_mut()
                    .find(|session| session.session_id == session_id)
                {
                    session.archived = archived;
                    session.pinned = pinned;
                    session.group_id = group_id;
                }
                vec![ClientEvent::SessionMetaChanged { session_id }]
            }
            ServerMessage::SessionHistory { messages } => {
                let Some(session_id) = self.attached_session.clone().or_else(|| {
                    messages
                        .first()
                        .map(|message| message.session_id.to_string())
                }) else {
                    return Vec::new();
                };
                self.attached_session = Some(session_id.clone());
                self.session_mut(&session_id).messages = messages;
                self.session_mut(&session_id).history_before = None;
                vec![ClientEvent::SessionHistoryLoaded { session_id }]
            }
            ServerMessage::SessionHistoryPage {
                session_id,
                messages,
                next_cursor,
                replace,
            } => {
                let session = self.session_mut(&session_id);
                if replace {
                    session.messages = messages;
                } else {
                    let mut all_messages = messages;
                    all_messages.append(&mut session.messages);
                    session.messages = all_messages;
                }
                session.history_before = next_cursor;
                vec![ClientEvent::SessionHistoryPageLoaded {
                    session_id,
                    replace,
                }]
            }
            ServerMessage::UserMessage {
                text, request_id, ..
            } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                let session = self.session_mut(&session_id);
                let optimistic = request_id.is_none()
                    && session.last_sent_prompt.as_deref() == Some(text.as_str());
                session.last_sent_prompt = None;
                if !optimistic {
                    self.record_prompt(&session_id, text);
                    self.session_mut(&session_id).last_sent_prompt = None;
                }
                let Some(message_id) = self
                    .session(&session_id)
                    .and_then(|session| session.messages.last())
                    .map(|message| message.id)
                else {
                    return Vec::new();
                };
                vec![
                    ClientEvent::MessageChanged {
                        session_id: session_id.clone(),
                    },
                    ClientEvent::UserMessage {
                        session_id,
                        request_id,
                        message_id,
                    },
                ]
            }
            ServerMessage::Provider { event } => self.apply_provider_event(event),
            ServerMessage::SessionActivitySnapshot {
                session_id,
                subagents,
                jobs,
            } => {
                let session = self.session_mut(&session_id);
                session.subagents = subagents;
                session.jobs = jobs;
                vec![ClientEvent::ActivitySnapshot { session_id }]
            }
            ServerMessage::JobUpdate {
                job_id,
                command,
                state,
            } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                let job = JobEntry {
                    job_id,
                    command,
                    state,
                };
                let jobs = &mut self.session_mut(&session_id).jobs;
                if let Some(existing) = jobs.iter_mut().find(|entry| entry.job_id == job.job_id) {
                    *existing = job.clone();
                } else {
                    jobs.push(job.clone());
                }
                vec![ClientEvent::JobUpdated { session_id, job }]
            }
            ServerMessage::TodoUpdated {
                session_id,
                request_id,
                todos,
            } => {
                self.session_mut(&session_id).todos = todos.clone();
                vec![ClientEvent::TodoUpdated {
                    session_id,
                    request_id,
                    todos,
                }]
            }
            ServerMessage::TodoUpdateError {
                session_id,
                request_id,
                message,
            } => {
                vec![ClientEvent::TodoUpdateError {
                    session_id,
                    request_id,
                    message,
                }]
            }
            ServerMessage::SubagentHistory {
                session_id,
                child_session_id,
                request_id,
                messages,
                error,
            } => {
                vec![ClientEvent::SubagentHistory {
                    session_id,
                    child_session_id,
                    request_id,
                    messages,
                    error,
                }]
            }
            ServerMessage::PartUpdated { part_id, part } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                let session = self.session_mut(&session_id);
                for message in &mut session.messages {
                    if let Some(existing) =
                        message.parts.iter_mut().find(|item| item.id() == part_id)
                    {
                        *existing = part.clone();
                        return vec![
                            ClientEvent::MessageChanged {
                                session_id: session_id.clone(),
                            },
                            ClientEvent::PartUpdated {
                                session_id,
                                part_id,
                                part: Box::new(part),
                            },
                        ];
                    }
                }
                Vec::new()
            }
            ServerMessage::ToolProgress { call_id, chunk } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                let session = self.session_mut(&session_id);
                for message in &mut session.messages {
                    if let Some(Part::ToolCall(part)) = message.parts.iter_mut().find(
                        |part| matches!(part, Part::ToolCall(tool) if tool.call_id == call_id),
                    ) {
                        if let ToolState::Running(state) = &mut part.state {
                            state.output.push_str(&chunk);
                            return vec![ClientEvent::ToolProgress {
                                session_id,
                                call_id,
                                chunk,
                            }];
                        }
                    }
                }
                Vec::new()
            }
            ServerMessage::NestedToolStart {
                parent_call_id,
                call_id,
                tool_name,
                input,
            } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                let session = self.session_mut(&session_id);
                if let Some(message) = session.messages.iter_mut().rev().find(|message| {
                    message.parts.iter().any(|part| {
                        matches!(part, Part::ToolCall(call) if call.call_id == parent_call_id)
                    })
                }) {
                    let calls = &mut message
                        .assistant
                        .get_or_insert_with(AssistantMeta::default)
                        .nested_tool_calls;
                    if !calls.iter().any(|call| call.call_id == call_id) {
                        calls.push(mew_message::NestedToolCall {
                            parent_call_id: parent_call_id.clone(),
                            call_id: call_id.clone(),
                            tool_name: tool_name.clone(),
                            input: input.clone(),
                            status: mew_message::NestedToolStatus::Running,
                            error: None,
                            output_bytes: None,
                        });
                        return vec![ClientEvent::NestedToolStart {
                            session_id,
                            parent_call_id,
                            call_id,
                            tool_name,
                            input,
                        }];
                    }
                }
                Vec::new()
            }
            ServerMessage::NestedToolEnd {
                parent_call_id,
                call_id,
                success,
                error,
                output_bytes,
            } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                let session = self.session_mut(&session_id);
                for message in session.messages.iter_mut().rev() {
                    if let Some(call) = message.assistant.as_mut().and_then(|meta| {
                        meta.nested_tool_calls.iter_mut().find(|call| {
                            call.parent_call_id == parent_call_id && call.call_id == call_id
                        })
                    }) {
                        call.status = if success {
                            mew_message::NestedToolStatus::Completed
                        } else {
                            mew_message::NestedToolStatus::Error
                        };
                        call.error = error.clone();
                        call.output_bytes = output_bytes;
                        return vec![ClientEvent::NestedToolEnd {
                            session_id,
                            parent_call_id,
                            call_id,
                            success,
                            error,
                            output_bytes,
                        }];
                    }
                }
                Vec::new()
            }
            ServerMessage::ToolStart { .. } | ServerMessage::ToolEnd { .. } => Vec::new(),
            ServerMessage::PermissionRequest {
                request_id,
                tool_name,
                input,
            } => self.add_action(ActionKind::Permission { tool_name, input }, request_id),
            ServerMessage::WorkspacePermissionRequest { request_id, path } => {
                self.add_action(ActionKind::WorkspacePermission { path }, request_id)
            }
            ServerMessage::AskUserRequest {
                request_id,
                call_id,
                questions,
                subagent,
            } => self.add_action(
                ActionKind::AskUser {
                    subagent,
                    call_id,
                    questions,
                },
                request_id,
            ),
            ServerMessage::GoalProposed {
                request_id,
                call_id,
                objective,
            } => self.add_action(ActionKind::GoalApproval { call_id, objective }, request_id),
            ServerMessage::SubagentPermissionRequest {
                request_id,
                parent_call_id,
                tool_name,
                input,
            } => self.add_action(
                ActionKind::SubagentPermission {
                    parent_call_id,
                    tool_name,
                    input,
                },
                request_id,
            ),
            ServerMessage::SubagentStart {
                parent_call_id,
                child_session_id,
                name,
                display_name,
            } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                let session = self.session_mut(&session_id);
                session
                    .subagents
                    .retain(|entry| entry.task_id != parent_call_id);
                session.subagents.push(SubagentEntry {
                    task_id: parent_call_id.clone(),
                    child_session_id: Some(child_session_id.clone()),
                    name: name.clone(),
                    display_name: display_name.clone(),
                    status: "running".into(),
                    tool_name: None,
                });
                vec![
                    ClientEvent::SubagentsChanged {
                        session_id: session_id.clone(),
                    },
                    ClientEvent::SubagentStarted {
                        session_id,
                        parent_call_id,
                        child_session_id,
                        name,
                        display_name,
                    },
                ]
            }
            ServerMessage::SubagentStatus {
                parent_call_id,
                tool_name,
                message,
            } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                let session = self.session_mut(&session_id);
                match session
                    .subagents
                    .iter_mut()
                    .find(|entry| entry.task_id == parent_call_id)
                {
                    Some(entry) => {
                        entry.status = message.clone();
                        entry.tool_name = Some(tool_name.clone());
                    }
                    None => session.subagents.push(SubagentEntry {
                        task_id: parent_call_id.clone(),
                        child_session_id: None,
                        name: String::new(),
                        display_name: None,
                        status: message.clone(),
                        tool_name: Some(tool_name.clone()),
                    }),
                }
                vec![
                    ClientEvent::SubagentsChanged {
                        session_id: session_id.clone(),
                    },
                    ClientEvent::SubagentStatus {
                        session_id,
                        parent_call_id,
                        tool_name,
                        message,
                    },
                ]
            }
            ServerMessage::SubagentEnd {
                parent_call_id,
                child_session_id,
                outcome,
                manifests,
            } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                let session = self.session_mut(&session_id);
                if session.subagents.iter().any(|entry| {
                    entry.task_id == parent_call_id
                        && entry
                            .child_session_id
                            .as_ref()
                            .is_some_and(|child| child != &child_session_id)
                }) {
                    return Vec::new();
                }
                session
                    .subagents
                    .retain(|entry| entry.task_id != parent_call_id);
                vec![
                    ClientEvent::SubagentsChanged {
                        session_id: session_id.clone(),
                    },
                    ClientEvent::SubagentEnded {
                        session_id,
                        parent_call_id,
                        child_session_id,
                        outcome,
                        manifests,
                    },
                ]
            }
            ServerMessage::TodosUpdated { todos } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return Vec::new();
                };
                self.session_mut(&session_id).todos = todos;
                vec![ClientEvent::TodosChanged { session_id }]
            }
            ServerMessage::ClientAttached {
                client_id,
                client_kind,
            } => {
                self.presence.retain(|entry| entry.client_id != client_id);
                self.presence.push(PresenceEntry {
                    client_id,
                    client_kind,
                });
                vec![ClientEvent::PresenceChanged]
            }
            ServerMessage::ClientDetached { client_id } => {
                self.presence.retain(|entry| entry.client_id != client_id);
                vec![ClientEvent::PresenceChanged]
            }
            ServerMessage::RequestResolved { request_id } => {
                if let Some(session_id) = self.attached_session.clone() {
                    self.session_mut(&session_id)
                        .pending_actions
                        .retain(|action| action.request_id != request_id);
                }
                vec![ClientEvent::RequestResolved { request_id }]
            }
            ServerMessage::SessionCleared => {
                if let Some(session_id) = self.attached_session.clone() {
                    let session = self.session_mut(&session_id);
                    session.messages.clear();
                    session.streaming_part_id = None;
                    session.streaming_text.clear();
                    session.last_sent_prompt = None;
                    session.retry = None;
                    return vec![
                        ClientEvent::MessageChanged {
                            session_id: session_id.clone(),
                        },
                        ClientEvent::SessionCleared { session_id },
                    ];
                }
                Vec::new()
            }
            ServerMessage::SessionUsageChanged {
                session_id,
                usage,
                context_tokens,
            } => {
                let session = self.session_mut(&session_id);
                session.usage = usage;
                session.context_tokens = context_tokens;
                vec![ClientEvent::UsageChanged { session_id }]
            }
            ServerMessage::ModelList { models } => {
                self.models = models;
                vec![ClientEvent::ModelListChanged]
            }
            ServerMessage::MentionCandidates { skills, subagents } => {
                self.mention_skills = skills;
                self.mention_subagents = subagents;
                vec![ClientEvent::MentionCandidatesChanged]
            }
            ServerMessage::PluginCommands { commands } => {
                self.plugin_commands = commands;
                vec![ClientEvent::PluginCommandsChanged]
            }
            ServerMessage::PluginCommandResult {
                session_id,
                request_id,
                output,
                error,
            } => vec![ClientEvent::PluginCommandResult {
                session_id,
                request_id,
                output,
                error,
            }],
            ServerMessage::ModelSwitched { provider, model } => {
                self.current_provider = Some(provider);
                self.current_model = Some(model);
                Vec::new()
            }
            ServerMessage::ThinkingVariantChanged { variant } => {
                self.thinking_variant = variant;
                Vec::new()
            }
            ServerMessage::PermissionModeChanged { mode } => {
                self.permission_mode = Some(mode.clone());
                vec![ClientEvent::PermissionModeChanged { mode }]
            }
            ServerMessage::PersonaSwitched { name } => {
                self.current_persona = Some(name);
                Vec::new()
            }
            ServerMessage::PersonaList { personas } => {
                self.current_persona = personas
                    .iter()
                    .find(|persona| persona.active)
                    .map(|persona| persona.name.clone());
                self.personas = personas;
                vec![ClientEvent::PersonaListChanged]
            }
            ServerMessage::ProjectList { projects } => {
                self.projects = projects;
                vec![ClientEvent::ProjectListChanged]
            }
            ServerMessage::SlashResult { text } => {
                let message_id = Ulid::new();
                let session_id = Ulid::new();
                let part_id = Ulid::new();
                let part = Part::Text(mew_message::TextPart {
                    base: mew_message::PartBase {
                        id: part_id,
                        message_id,
                        session_id,
                    },
                    text,
                    synthetic: true,
                });
                let mut events = self.apply_provider_event(ProviderEventWire::PartStart { part });
                events.extend(self.apply_provider_event(ProviderEventWire::PartEnd { part_id }));
                events.extend(self.apply_provider_event(ProviderEventWire::MessageEnd {
                    finish: mew_message::Finish::Stop,
                    usage: mew_message::Tokens::default(),
                    cost: 0.0,
                    manifest: None,
                }));
                events
            }
            ServerMessage::BrowserState {
                open,
                url,
                title,
                tab_id,
            } => {
                self.browser = BrowserState {
                    open,
                    url: url.clone(),
                    title: title.clone(),
                    tab_id: tab_id.clone(),
                    snapshot: self.browser.snapshot.take(),
                    screenshot: self.browser.screenshot.take(),
                    error: None,
                };
                vec![ClientEvent::BrowserStateChanged {
                    open,
                    url,
                    title,
                    tab_id,
                }]
            }
            ServerMessage::BrowserSnapshot {
                snapshot,
                url,
                title,
                tab_id,
            } => {
                self.browser.open = true;
                self.browser.url = Some(url.clone());
                self.browser.title = Some(title.clone());
                self.browser.tab_id = tab_id.clone();
                self.browser.snapshot = Some(snapshot.clone());
                self.browser.error = None;
                vec![ClientEvent::BrowserSnapshot {
                    snapshot,
                    url,
                    title,
                    tab_id,
                }]
            }
            ServerMessage::BrowserScreenshot { data, url, tab_id } => {
                self.browser.open = true;
                self.browser.url = Some(url.clone());
                self.browser.tab_id = tab_id.clone();
                self.browser.screenshot = Some(data.clone());
                self.browser.error = None;
                vec![ClientEvent::BrowserScreenshot { data, url, tab_id }]
            }
            ServerMessage::BrowserError { message, tab_id } => {
                self.browser.error = Some(message.clone());
                vec![ClientEvent::BrowserError { message, tab_id }]
            }
            ServerMessage::BrowserPageRegistration {
                session_id,
                page_instance,
                error,
            } => {
                vec![ClientEvent::BrowserPageRegistration {
                    session_id,
                    page_instance,
                    error,
                }]
            }
            ServerMessage::TerminalOpened { terminal_id, .. } => {
                vec![ClientEvent::TerminalOpened { terminal_id }]
            }
            ServerMessage::TerminalOutput {
                terminal_id,
                bytes,
                data_base64,
            } => {
                let decoded = mew_protocol::decode_terminal_bytes(&bytes, data_base64.as_deref());
                vec![ClientEvent::TerminalOutput {
                    terminal_id,
                    bytes: decoded,
                }]
            }
            ServerMessage::TerminalList { .. } => Vec::new(),
            ServerMessage::TerminalExited {
                terminal_id,
                status,
            } => vec![ClientEvent::TerminalExited {
                terminal_id,
                status,
            }],
            ServerMessage::TerminalError {
                terminal_id,
                message,
            } => vec![ClientEvent::TerminalError {
                terminal_id,
                message,
            }],
            ServerMessage::DirListing {
                session_id,
                path,
                entries,
            } => {
                self.dir_listing_session_id = Some(session_id);
                self.dir_listing_path = Some(path);
                self.dir_listing = entries;
                vec![ClientEvent::FileTreeChanged]
            }
            ServerMessage::FsChanged { session_id, .. } => {
                vec![ClientEvent::WorkspaceChanged { session_id }]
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
            } => vec![ClientEvent::JobOutput {
                session_id,
                job_id,
                request_id,
                offset,
                next_offset,
                output,
                done,
                incomplete,
            }],
            ServerMessage::JobOutputError {
                session_id,
                job_id,
                request_id,
                message,
            } => vec![ClientEvent::JobOutputError {
                session_id,
                job_id,
                request_id,
                message,
            }],
            ServerMessage::SessionDiff {
                session_id,
                request_id,
                files,
            } => {
                vec![ClientEvent::SessionDiff {
                    session_id,
                    request_id,
                    files,
                }]
            }
            ServerMessage::SessionDiffError {
                session_id,
                request_id,
                message,
            } => {
                vec![ClientEvent::SessionDiffError {
                    session_id,
                    request_id,
                    message,
                }]
            }
            ServerMessage::ErrorEvent { message } => {
                let Some(session_id) = self.attached_session.clone() else {
                    return vec![ClientEvent::Error(message)];
                };
                self.session_mut(&session_id).retry = None;
                self.session_turn_outcomes.insert(
                    session_id.clone(),
                    TurnOutcome::Failed {
                        detail: Some(message.clone()),
                    },
                );
                vec![
                    ClientEvent::SessionListChanged,
                    ClientEvent::TurnError {
                        session_id,
                        message,
                    },
                ]
            }
            ServerMessage::Error { message } => {
                vec![ClientEvent::Error(message)]
            }
            _ => Vec::new(),
        }
    }

    fn add_action(&mut self, kind: ActionKind, request_id: String) -> Vec<ClientEvent> {
        let Some(session_id) = self.attached_session.clone() else {
            return Vec::new();
        };
        let actions = &mut self.session_mut(&session_id).pending_actions;
        if let Some(action) = actions
            .iter_mut()
            .find(|action| action.request_id == request_id)
        {
            action.kind = kind;
        } else {
            actions.push(PendingAction {
                request_id: request_id.clone(),
                kind,
            });
        }
        vec![ClientEvent::RequiredActionChanged {
            session_id,
            request_id,
        }]
    }

    fn apply_provider_event(&mut self, event: ProviderEventWire) -> Vec<ClientEvent> {
        let Some(session_id) = self.attached_session.clone() else {
            return Vec::new();
        };
        let session = self.session_mut(&session_id);
        if !matches!(&event, ProviderEventWire::RetryWait { .. }) {
            session.retry = None;
        }
        match event {
            ProviderEventWire::PartStart { part } => {
                let part_id = part.id();
                match &part {
                    Part::Text(part) => {
                        session.streaming_part_id = Some(part_id);
                        session.streaming_text = part.text.clone();
                    }
                    Part::Reasoning(part) => {
                        session.streaming_part_id = Some(part_id);
                        session.streaming_text = part.text.clone();
                    }
                    _ => {}
                }
                let message_id = match &part {
                    Part::Text(part) => part.base.message_id,
                    Part::Reasoning(part) => part.base.message_id,
                    Part::File(part) => part.base.message_id,
                    Part::Artifact(part) => part.base.message_id,
                    Part::ToolCall(part) => part.base.message_id,
                    Part::ToolResult(part) => part.base.message_id,
                    Part::Compaction(part) => part.base.message_id,
                };
                let has_message = session
                    .messages
                    .last()
                    .map(|message| message.id == message_id && message.role == Role::Assistant)
                    .unwrap_or(false);
                if !has_message {
                    session.messages.push(Message {
                        id: message_id,
                        session_id: Ulid::from_string(&session.session_id)
                            .unwrap_or_else(|_| Ulid::new()),
                        role: Role::Assistant,
                        parts: Vec::new(),
                        time: Time {
                            created: now_millis(),
                            completed: None,
                        },
                        assistant: None,
                    });
                }
                session
                    .messages
                    .last_mut()
                    .expect("assistant message")
                    .parts
                    .push(part);
                vec![ClientEvent::MessageChanged { session_id }]
            }
            ProviderEventWire::PartDelta { part_id, delta, .. } => {
                if session.streaming_part_id != Some(part_id) {
                    return Vec::new();
                }
                session.streaming_text.push_str(&delta);
                for message in session.messages.iter_mut().rev() {
                    if let Some(part) = message.parts.iter_mut().find(|part| part.id() == part_id) {
                        match part {
                            Part::Text(part) => part.text.push_str(&delta),
                            Part::Reasoning(part) => part.text.push_str(&delta),
                            _ => {}
                        }
                        break;
                    }
                }
                vec![ClientEvent::TextDelta {
                    session_id,
                    part_id,
                    delta,
                }]
            }
            ProviderEventWire::PartEnd { part_id } => {
                if session.streaming_part_id == Some(part_id) {
                    session.streaming_part_id = None;
                    session.streaming_text.clear();
                }
                vec![ClientEvent::ProviderPartEnded {
                    session_id,
                    part_id,
                }]
            }
            ProviderEventWire::MessageEnd {
                usage,
                cost,
                finish,
                manifest,
            } => {
                session.streaming_part_id = None;
                session.streaming_text.clear();
                session.usage.input_tokens += usage.input as u64;
                session.usage.output_tokens += usage.output as u64;
                session.usage.cost += cost;
                session.usage.turns += 1;
                if usage.input > 0 {
                    session.context_tokens = Some(usage.input as u64);
                }
                if let Some(message) = session
                    .messages
                    .iter_mut()
                    .rev()
                    .find(|m| m.role == Role::Assistant)
                {
                    let assistant = message.assistant.get_or_insert(AssistantMeta {
                        provider_id: session.provider.clone().unwrap_or_default(),
                        model_id: session.model.clone().unwrap_or_default(),
                        cost: 0.0,
                        tokens: usage,
                        finish: None,
                        error: None,
                        manifest: None,
                        nested_tool_calls: Vec::new(),
                    });
                    assistant.cost += cost;
                    assistant.tokens = usage;
                    assistant.finish = Some(finish);
                    assistant.manifest = manifest;
                }
                vec![ClientEvent::ProviderMessageEnded {
                    session_id,
                    cost,
                    input_tokens: usage.input,
                    output_tokens: usage.output,
                }]
            }
            ProviderEventWire::Error(error) => vec![ClientEvent::TurnError {
                session_id,
                message: error.message,
            }],
            ProviderEventWire::RetryWait {
                attempt,
                max_attempts,
                delay_secs,
                reason,
            } => {
                let retry = ProviderRetry {
                    attempt,
                    max_attempts,
                    delay_secs,
                    reason,
                };
                session.retry = Some(retry.clone());
                vec![ClientEvent::RetryWait { session_id, retry }]
            }
        }
    }

    pub fn permission_response(request_id: String, decision: PermissionDecision) -> ClientMessage {
        ClientMessage::PermissionResponse {
            request_id,
            decision,
        }
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mew_message::{
        Finish, PartBase, TextPart, Tokens, ToolCallPart, ToolState, ToolStateRunning, ToolTime,
    };

    fn session_ready(state: &mut ClientState) {
        state.apply_server_message(ServerMessage::SessionReady {
            session_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
            cwd: Some("/tmp/project".into()),
            scratch: false,
            model: Some("gpt-test".into()),
            provider: Some("fake".into()),
            permission_mode: Some("standard".into()),
        });
    }

    fn activity(state: &mut ClientState, session_id: &str, running: bool) {
        state.apply_server_message(ServerMessage::SessionActivityChanged {
            session_id: session_id.into(),
            activity: if running {
                mew_protocol::SessionState::Running
            } else {
                mew_protocol::SessionState::Active
            },
            cancelled: false,
        });
    }

    fn provider_message_end(state: &mut ClientState, finish: Finish) {
        state.apply_server_message(ServerMessage::Provider {
            event: ProviderEventWire::MessageEnd {
                finish,
                usage: Tokens {
                    input: 7,
                    output: 2,
                    reasoning: 0,
                    cache_read: 0,
                    cache_write: 0,
                },
                cost: 0.01,
                manifest: None,
            },
        });
    }

    #[test]
    fn provider_message_boundaries_do_not_change_run_state() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let id = state.attached_session.clone().unwrap();
        let message_id = Ulid::new();
        state.apply_server_message(ServerMessage::Provider {
            event: ProviderEventWire::PartStart {
                part: Part::Text(TextPart {
                    base: PartBase {
                        id: Ulid::new(),
                        message_id,
                        session_id: Ulid::from_string(&id).unwrap(),
                    },
                    text: "late provider data".into(),
                    synthetic: false,
                }),
            },
        });
        assert!(
            !state.session(&id).unwrap().running,
            "only daemon activity starts a run"
        );
        activity(&mut state, &id, true);
        provider_message_end(&mut state, Finish::ToolUse);
        assert!(
            state.session(&id).unwrap().running,
            "provider completion leaves tools busy"
        );
        state.apply_server_message(ServerMessage::AskUserRequest {
            subagent: None,
            request_id: "question".into(),
            call_id: "ask".into(),
            questions: vec![],
        });
        assert!(
            state.session(&id).unwrap().running,
            "waiting for input is part of the run"
        );
        provider_message_end(&mut state, Finish::Stop);
        assert!(
            state.session(&id).unwrap().running,
            "final provider completion still awaits daemon shutdown"
        );
        assert_eq!(state.session(&id).unwrap().usage.input_tokens, 14);
        activity(&mut state, &id, false);
        assert!(!state.session(&id).unwrap().running);
    }

    #[test]
    fn attaching_replays_run_state_without_provider_events() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let id = state.attached_session.clone().unwrap();
        state.apply_server_message(ServerMessage::SessionHistoryPage {
            session_id: id.clone(),
            messages: vec![],
            next_cursor: None,
            replace: true,
        });
        activity(&mut state, &id, true);
        assert!(state.session(&id).unwrap().running);
        activity(&mut state, &id, false);
        assert!(!state.session(&id).unwrap().running);
    }

    #[test]
    fn failed_provider_and_cancel_completion_wait_for_daemon_activity() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let id = state.attached_session.clone().unwrap();
        activity(&mut state, &id, true);
        provider_message_end(&mut state, Finish::Error);
        assert!(state.session(&id).unwrap().running);
        activity(&mut state, &id, false);
        assert!(!state.session(&id).unwrap().running);
        provider_message_end(&mut state, Finish::Stop);
        assert!(!state.session(&id).unwrap().running);
    }

    #[test]
    fn background_activity_does_not_change_the_attached_run() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let attached = state.attached_session.clone().unwrap();
        activity(&mut state, &attached, true);
        activity(&mut state, "background", true);
        activity(&mut state, "background", false);
        assert!(state.session(&attached).unwrap().running);
        assert!(!state.session("background").unwrap().running);
    }

    #[test]
    fn manual_persona_selection_updates_state_without_requesting_input() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        state.apply_server_message(ServerMessage::PersonaSwitched {
            name: "builder".into(),
        });
        assert_eq!(state.current_persona.as_deref(), Some("builder"));
        assert!(state
            .session(state.attached_session.as_deref().unwrap())
            .unwrap()
            .pending_actions
            .is_empty());
    }

    #[test]
    fn retired_handoff_tool_history_remains_visible_without_an_action() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let session_id = state.attached_session.clone().unwrap();
        let session_ulid = Ulid::from_string(&session_id).unwrap();
        let message_id = Ulid::new();
        let message = Message {
            id: message_id,
            session_id: session_ulid,
            role: Role::Assistant,
            parts: vec![Part::ToolCall(ToolCallPart {
                base: PartBase {
                    id: Ulid::new(),
                    message_id,
                    session_id: session_ulid,
                },
                tool_name: "handoff_plan".into(),
                call_id: "old-handoff".into(),
                state: ToolState::Running(ToolStateRunning {
                    input: serde_json::json!({"plan_path": "PLAN.md", "persona": "builder"}),
                    output: String::new(),
                    time: ToolTime {
                        start: 0,
                        end: None,
                    },
                }),
                raw_input: String::new(),
            })],
            time: Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        };
        state.apply_server_message(ServerMessage::SessionHistory {
            messages: vec![message],
        });
        let session = state.session(&session_id).unwrap();
        assert!(
            matches!(&session.messages[0].parts[0], Part::ToolCall(part) if part.tool_name == "handoff_plan")
        );
        assert!(session.pending_actions.is_empty());
        assert!(state.current_persona.is_none());
    }

    #[test]
    fn prompt_echo_is_not_added_twice() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let id = state.attached_session.clone().unwrap();
        state.record_prompt(&id, "hello".into());
        let before = state.session(&id).unwrap().messages.len();

        let events = state.apply_server_message(ServerMessage::UserMessage {
            text: "hello".into(),
            request_id: None,
            steered: false,
        });
        assert!(events.iter().any(|event| matches!(
            event,
            ClientEvent::UserMessage {
                request_id: None,
                ..
            }
        )));
        assert_eq!(state.session(&id).unwrap().messages.len(), before);
    }

    #[test]
    fn session_history_keeps_the_session_ready_identifier() {
        let mut state = ClientState::default();
        state.apply_server_message(ServerMessage::SessionReady {
            session_id: "sess_01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
            cwd: Some("/tmp/project".into()),
            scratch: false,
            model: Some("gpt-test".into()),
            provider: Some("fake".into()),
            permission_mode: Some("standard".into()),
        });
        let message_id = Ulid::new();
        let session_ulid = Ulid::from_string("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap();
        let events = state.apply_server_message(ServerMessage::SessionHistory {
            messages: vec![Message {
                id: message_id,
                session_id: session_ulid,
                role: Role::User,
                parts: Vec::new(),
                time: Time {
                    created: 0,
                    completed: None,
                },
                assistant: None,
            }],
        });

        assert!(matches!(
            events.as_slice(),
            [ClientEvent::SessionHistoryLoaded { session_id }]
                if session_id == "sess_01ARZ3NDEKTSV4RRFFQ69G5FAV"
        ));
        assert_eq!(
            state.attached_session.as_deref(),
            Some("sess_01ARZ3NDEKTSV4RRFFQ69G5FAV")
        );
        assert_eq!(
            state
                .session("sess_01ARZ3NDEKTSV4RRFFQ69G5FAV")
                .unwrap()
                .messages
                .len(),
            1
        );
        assert!(state.session("01ARZ3NDEKTSV4RRFFQ69G5FAV").is_none());
    }

    #[test]
    fn ui_snapshot_keeps_only_the_attached_session() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        state
            .session_mut("01ARZ3NDEKTSV4RRFFQ69G5FAV-other")
            .record_prompt("background history".into());

        let snapshot = state.ui_snapshot();

        assert_eq!(snapshot.sessions.len(), 1);
        assert!(snapshot
            .session(state.attached_session.as_deref().unwrap())
            .is_some());
        assert!(snapshot
            .session("01ARZ3NDEKTSV4RRFFQ69G5FAV-other")
            .is_none());
    }

    #[test]
    fn provider_stream_updates_message_and_usage() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let session_id = state.attached_session.clone().unwrap();
        let session_ulid = Ulid::from_string(&session_id).unwrap();
        let message_id = Ulid::new();
        let part_id = Ulid::new();
        let part = Part::Text(TextPart {
            base: PartBase {
                id: part_id,
                message_id,
                session_id: session_ulid,
            },
            text: "hello".into(),
            synthetic: false,
        });

        state.apply_server_message(ServerMessage::Provider {
            event: ProviderEventWire::PartStart { part },
        });
        let events = state.apply_server_message(ServerMessage::Provider {
            event: ProviderEventWire::PartDelta {
                part_id,
                field: "text".into(),
                delta: " world".into(),
            },
        });
        assert!(
            matches!(events.as_slice(), [ClientEvent::TextDelta { delta, .. }] if delta == " world")
        );
        state.apply_server_message(ServerMessage::Provider {
            event: ProviderEventWire::MessageEnd {
                finish: Finish::Stop,
                usage: Tokens {
                    input: 10,
                    output: 4,
                    ..Tokens::default()
                },
                cost: 0.25,
                manifest: None,
            },
        });

        let session = state.session(&session_id).unwrap();
        assert_eq!(session.messages.len(), 1);
        assert!(
            matches!(&session.messages[0].parts[0], Part::Text(part) if part.text == "hello world")
        );
        assert_eq!(session.usage.input_tokens, 10);
        assert_eq!(session.usage.output_tokens, 4);
        assert_eq!(session.usage.turns, 1);
        assert!(!session.running);
    }

    #[test]
    fn tool_progress_updates_the_running_tool_part() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let session_id = state.attached_session.clone().unwrap();
        let session_ulid = Ulid::from_string(&session_id).unwrap();
        let message_id = Ulid::new();
        let part_id = Ulid::new();
        state.apply_server_message(ServerMessage::Provider {
            event: ProviderEventWire::PartStart {
                part: Part::ToolCall(ToolCallPart {
                    base: PartBase {
                        id: part_id,
                        message_id,
                        session_id: session_ulid,
                    },
                    tool_name: "shell".into(),
                    call_id: "call-1".into(),
                    state: ToolState::Running(ToolStateRunning {
                        input: serde_json::json!({"command": "pwd"}),
                        output: String::new(),
                        time: ToolTime {
                            start: 0,
                            end: None,
                        },
                    }),
                    raw_input: String::new(),
                }),
            },
        });

        let events = state.apply_server_message(ServerMessage::ToolProgress {
            call_id: "call-1".into(),
            chunk: "/tmp/mew\n".into(),
        });
        assert!(matches!(
            events.as_slice(),
            [ClientEvent::ToolProgress { session_id: changed, call_id, chunk }]
                if changed == &session_id && call_id == "call-1" && chunk == "/tmp/mew\n"
        ));
        assert!(matches!(
            &state.session(&session_id).unwrap().messages[0].parts[0],
            Part::ToolCall(part) if part.state.output() == Some("/tmp/mew\n")
        ));
    }

    #[test]
    fn nested_tool_events_update_the_parent_message_and_survive_replay() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let session_id = state.attached_session.clone().unwrap();
        let session_ulid = Ulid::from_string(&session_id).unwrap();
        state.apply_server_message(ServerMessage::Provider {
            event: ProviderEventWire::PartStart {
                part: Part::ToolCall(ToolCallPart {
                    base: PartBase {
                        id: Ulid::new(),
                        message_id: Ulid::new(),
                        session_id: session_ulid,
                    },
                    tool_name: "python".into(),
                    call_id: "outer".into(),
                    state: ToolState::Running(ToolStateRunning {
                        input: serde_json::json!({"source": "tools.write(...)"}),
                        output: String::new(),
                        time: ToolTime {
                            start: 0,
                            end: None,
                        },
                    }),
                    raw_input: String::new(),
                }),
            },
        });
        let start = ServerMessage::NestedToolStart {
            parent_call_id: "outer".into(),
            call_id: "outer:1".into(),
            tool_name: "write".into(),
            input: serde_json::json!({"path": "note.txt"}),
        };
        let events = state.apply_server_message(start.clone());
        assert!(matches!(
            events.as_slice(),
            [ClientEvent::NestedToolStart { .. }]
        ));
        state.apply_server_message(ServerMessage::NestedToolEnd {
            parent_call_id: "outer".into(),
            call_id: "outer:1".into(),
            success: false,
            error: Some("permission denied".into()),
            output_bytes: None,
        });
        state.apply_server_message(start);
        let calls = &state.session(&session_id).unwrap().messages[0]
            .assistant
            .as_ref()
            .unwrap()
            .nested_tool_calls;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].input["path"], "note.txt");
        assert_eq!(calls[0].status, mew_message::NestedToolStatus::Error);
        assert_eq!(calls[0].error.as_deref(), Some("permission denied"));
    }

    #[test]
    fn required_action_replays_are_idempotent() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let requests = [
            ServerMessage::PermissionRequest {
                request_id: "permission".into(),
                tool_name: "shell".into(),
                input: serde_json::json!({}),
            },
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
                request_id: "question".into(),
                call_id: "call".into(),
                questions: vec![],
            },
            ServerMessage::GoalProposed {
                request_id: "goal".into(),
                call_id: "goal-call".into(),
                objective: "finish".into(),
            },
        ];
        for request in requests {
            state.apply_server_message(request.clone());
            state.apply_server_message(request);
        }
        let id = state.attached_session.as_deref().unwrap();
        assert_eq!(state.session(id).unwrap().pending_actions.len(), 5);
        state.apply_server_message(ServerMessage::SessionHistoryPage {
            session_id: id.into(),
            messages: vec![],
            next_cursor: None,
            replace: false,
        });
        assert_eq!(
            state
                .session(state.attached_session.as_deref().unwrap())
                .unwrap()
                .pending_actions
                .len(),
            5
        );
        session_ready(&mut state);
        assert!(state
            .session(state.attached_session.as_deref().unwrap())
            .unwrap()
            .pending_actions
            .is_empty());
    }

    #[test]
    fn resolution_and_attach_reset_only_affect_the_attached_session() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let first = state.attached_session.clone().unwrap();
        state.apply_server_message(ServerMessage::WorkspacePermissionRequest {
            request_id: "same-id".into(),
            path: "/first".into(),
        });
        state.apply_server_message(ServerMessage::SessionReady {
            session_id: "second".into(),
            cwd: None,
            scratch: false,
            model: None,
            provider: None,
            permission_mode: None,
        });
        state.apply_server_message(ServerMessage::WorkspacePermissionRequest {
            request_id: "same-id".into(),
            path: "/second".into(),
        });
        state.apply_server_message(ServerMessage::RequestResolved {
            request_id: "same-id".into(),
        });
        assert!(state.session("second").unwrap().pending_actions.is_empty());
        assert_eq!(state.session(&first).unwrap().pending_actions.len(), 1);
        session_ready(&mut state);
        assert!(state.session(&first).unwrap().pending_actions.is_empty());
    }

    #[test]
    fn required_actions_are_stored_and_resolved() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let session_id = state.attached_session.clone().unwrap();
        let events = state.apply_server_message(ServerMessage::PermissionRequest {
            request_id: "request-1".into(),
            tool_name: "shell".into(),
            input: serde_json::json!({"command": "pwd"}),
        });
        assert!(
            matches!(events.as_slice(), [ClientEvent::RequiredActionChanged { request_id, .. }] if request_id == "request-1")
        );
        assert_eq!(state.session(&session_id).unwrap().pending_actions.len(), 1);

        state.apply_server_message(ServerMessage::RequestResolved {
            request_id: "request-1".into(),
        });
        assert!(state
            .session(&session_id)
            .unwrap()
            .pending_actions
            .is_empty());
    }

    #[test]
    fn terminal_messages_become_client_events_without_touching_transcript() {
        let mut state = ClientState::default();
        let opened = state.apply_server_message(ServerMessage::TerminalOpened {
            terminal_id: "term-1".into(),
            cwd: Some("/tmp".into()),
            rows: 24,
            cols: 80,
        });
        assert!(matches!(
            opened.as_slice(),
            [ClientEvent::TerminalOpened { terminal_id }] if terminal_id == "term-1"
        ));

        let output = state.apply_server_message(ServerMessage::TerminalOutput {
            terminal_id: "term-1".into(),
            bytes: Vec::new(),
            data_base64: Some(mew_protocol::encode_terminal_bytes(b"$ pwd\n")),
        });
        assert!(matches!(
            output.as_slice(),
            [ClientEvent::TerminalOutput { terminal_id, bytes }]
                if terminal_id == "term-1" && bytes == b"$ pwd\n"
        ));
        assert!(state.sessions.is_empty());
    }

    #[test]
    fn persona_list_keeps_active_persona_in_shared_state() {
        let mut state = ClientState::default();
        let events = state.apply_server_message(ServerMessage::PersonaList {
            personas: vec![
                PersonaInfo {
                    name: "default".into(),
                    description: "Default".into(),
                    color: None,
                    active: false,
                },
                PersonaInfo {
                    name: "reviewer".into(),
                    description: "Reviews code".into(),
                    color: Some("blue".into()),
                    active: true,
                },
            ],
        });

        assert!(matches!(
            events.as_slice(),
            [ClientEvent::PersonaListChanged]
        ));
        assert_eq!(state.personas.len(), 2);
        assert_eq!(state.current_persona.as_deref(), Some("reviewer"));
    }

    #[test]
    fn model_list_updates_shared_state_and_emits_a_catalog_event() {
        let mut state = ClientState::default();
        let events = state.apply_server_message(ServerMessage::ModelList {
            models: vec![ModelInfo {
                id: "fake/fake".into(),
                provider: "fake".into(),
                model: "fake".into(),
                display_name: Some("Local Model".into()),
                description: Some("local test model".into()),
                thinking_variants: Vec::new(),
                thinking_budget: None,
                thinking_always_on: false,
                context_window: None,
            }],
        });

        assert!(matches!(events.as_slice(), [ClientEvent::ModelListChanged]));
        assert_eq!(state.models[0].id, "fake/fake");
        assert_eq!(state.models[0].display_name.as_deref(), Some("Local Model"));
    }

    #[test]
    fn permission_mode_change_emits_a_targeted_event() {
        let mut state = ClientState::default();
        let events = state.apply_server_message(ServerMessage::PermissionModeChanged {
            mode: "permissive".into(),
        });

        assert!(matches!(
            events.as_slice(),
            [ClientEvent::PermissionModeChanged { mode }] if mode == "permissive"
        ));
        assert_eq!(state.permission_mode.as_deref(), Some("permissive"));
    }

    #[test]
    fn groups_and_session_metadata_are_reduced_for_sidebar_clients() {
        let mut state = ClientState::default();
        let group = mew_protocol::GroupInfo {
            id: "grp_1".into(),
            name: "Project work".into(),
            color: Some("blue".into()),
            order: 0,
        };
        let events = state.apply_server_message(ServerMessage::GroupList {
            groups: vec![group.clone()],
        });
        assert!(matches!(events.as_slice(), [ClientEvent::GroupsChanged]));
        assert_eq!(state.groups, vec![group]);

        state.session_list.push(SessionInfo {
            session_id: "session-1".into(),
            state: mew_protocol::SessionState::Idle,
            model: None,
            provider: None,
            created_at: 0,
            last_message_at: None,
            title: Some("A session".into()),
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
        });
        let events = state.apply_server_message(ServerMessage::SessionMetaChanged {
            session_id: "session-1".into(),
            archived: false,
            pinned: true,
            group_id: Some("grp_1".into()),
        });
        assert!(matches!(
            events.as_slice(),
            [ClientEvent::SessionMetaChanged { session_id }] if session_id == "session-1"
        ));
        assert_eq!(state.session_list[0].group_id.as_deref(), Some("grp_1"));
        assert!(state.session_list[0].pinned);
    }

    #[test]
    fn browser_state_and_events_share_tab_identity() {
        let mut state = ClientState::default();
        let events = state.apply_server_message(ServerMessage::BrowserState {
            open: true,
            url: Some("https://example.com".into()),
            title: Some("Example".into()),
            tab_id: Some("browser-1".into()),
        });

        assert_eq!(state.browser.url.as_deref(), Some("https://example.com"));
        assert!(matches!(
            events.as_slice(),
            [ClientEvent::BrowserStateChanged { tab_id, url, .. }]
                if tab_id.as_deref() == Some("browser-1")
                    && url.as_deref() == Some("https://example.com")
        ));

        let events = state.apply_server_message(ServerMessage::BrowserError {
            message: "navigation failed".into(),
            tab_id: Some("browser-1".into()),
        });
        assert_eq!(state.browser.error.as_deref(), Some("navigation failed"));
        assert!(matches!(
            events.as_slice(),
            [ClientEvent::BrowserError { tab_id, .. }]
                if tab_id.as_deref() == Some("browser-1")
        ));
    }

    #[test]
    fn background_browser_registration_keeps_its_exact_origin() {
        let mut state = ClientState::default();
        state.browser.error = Some("selected page error".into());
        let events = state.apply_server_message(ServerMessage::BrowserPageRegistration {
            session_id: "background-a".into(),
            page_instance: "page-a".into(),
            error: Some("incompatible CLI".into()),
        });
        assert!(
            matches!(events.as_slice(), [ClientEvent::BrowserPageRegistration { session_id, page_instance, error }] if session_id == "background-a" && page_instance == "page-a" && error.as_deref() == Some("incompatible CLI"))
        );
        assert_eq!(state.browser.error.as_deref(), Some("selected page error"));
    }

    #[test]
    fn subagent_lifecycle_is_tracked_per_session() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let session_id = state.attached_session.clone().unwrap();

        let events = state.apply_server_message(ServerMessage::SubagentStart {
            parent_call_id: "call-1".into(),
            name: "researcher".into(),
            child_session_id: "01H".into(),
            display_name: Some("Curie".into()),
        });
        assert!(matches!(
            events.as_slice(),
            [ClientEvent::SubagentsChanged { session_id: changed }, ClientEvent::SubagentStarted { .. }] if changed == &session_id
        ));
        assert_eq!(state.session(&session_id).unwrap().subagents.len(), 1);

        let events = state.apply_server_message(ServerMessage::SubagentStatus {
            parent_call_id: "call-1".into(),
            tool_name: "shell".into(),
            message: "scanning".into(),
        });
        assert!(matches!(
            events.as_slice(),
            [
                ClientEvent::SubagentsChanged { .. },
                ClientEvent::SubagentStatus { .. }
            ]
        ));
        let entry = &state.session(&session_id).unwrap().subagents[0];
        assert_eq!(entry.task_id, "call-1");
        assert_eq!(entry.status, "scanning");
        assert_eq!(entry.tool_name.as_deref(), Some("shell"));
        assert_eq!(entry.display_name.as_deref(), Some("Curie"));

        let events = state.apply_server_message(ServerMessage::SubagentEnd {
            parent_call_id: "call-1".into(),
            child_session_id: "01H".into(),
            outcome: mew_protocol::SubagentOutcome::Completed,
            manifests: Vec::new(),
        });
        assert!(matches!(
            events.as_slice(),
            [
                ClientEvent::SubagentsChanged { .. },
                ClientEvent::SubagentEnded { .. }
            ]
        ));
        assert!(state.session(&session_id).unwrap().subagents.is_empty());
    }

    #[test]
    fn subagent_status_without_a_start_creates_an_entry() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let session_id = state.attached_session.clone().unwrap();

        let events = state.apply_server_message(ServerMessage::SubagentStatus {
            parent_call_id: "call-9".into(),
            tool_name: "read".into(),
            message: "reading files".into(),
        });

        assert!(matches!(
            events.as_slice(),
            [
                ClientEvent::SubagentsChanged { .. },
                ClientEvent::SubagentStatus { .. }
            ]
        ));
        let entry = &state.session(&session_id).unwrap().subagents[0];
        assert_eq!(entry.task_id, "call-9");
        assert_eq!(entry.status, "reading files");
    }

    #[test]
    fn todos_updated_replaces_the_session_todos() {
        let mut state = ClientState::default();
        session_ready(&mut state);
        let session_id = state.attached_session.clone().unwrap();

        let events = state.apply_server_message(ServerMessage::TodosUpdated {
            todos: vec![
                Todo {
                    id: 1,
                    content: "first".into(),
                    status: "completed".into(),
                    depends_on: Vec::new(),
                },
                Todo {
                    id: 2,
                    content: "second".into(),
                    status: "in_progress".into(),
                    depends_on: vec![1],
                },
            ],
        });

        assert!(matches!(
            events.as_slice(),
            [ClientEvent::TodosChanged { session_id: changed }] if changed == &session_id
        ));
        let todos = &state.session(&session_id).unwrap().todos;
        assert_eq!(todos.len(), 2);
        assert_eq!(todos[1].depends_on, vec![1]);
    }

    #[test]
    fn presence_is_tracked() {
        let mut state = ClientState::default();

        let events = state.apply_server_message(ServerMessage::ClientAttached {
            client_id: 7,
            client_kind: ClientKind::Web,
        });
        assert!(matches!(events.as_slice(), [ClientEvent::PresenceChanged]));
        assert_eq!(state.presence.len(), 1);
        assert_eq!(state.presence[0].client_kind, ClientKind::Web);

        let events = state.apply_server_message(ServerMessage::ClientDetached { client_id: 7 });
        assert!(matches!(events.as_slice(), [ClientEvent::PresenceChanged]));
        assert!(state.presence.is_empty());
    }

    #[test]
    fn session_ready_clears_session_scoped_presence() {
        let mut state = ClientState::default();
        state.presence.push(PresenceEntry {
            client_id: 7,
            client_kind: ClientKind::Web,
        });

        state.apply_server_message(ServerMessage::SessionReady {
            session_id: "session-2".into(),
            cwd: None,
            scratch: false,
            model: None,
            provider: None,
            permission_mode: None,
        });

        assert!(state.presence.is_empty());
    }

    #[test]
    fn session_completion_reports_outcome_even_for_attached_session() {
        for attached in [false, true] {
            let mut state = ClientState {
                attached_session: attached.then(|| "session-1".into()),
                ..ClientState::default()
            };
            state.unread_completions.insert("session-1".into());
            state.session_turn_outcomes.insert(
                "session-1".into(),
                TurnOutcome::Failed {
                    detail: Some("earlier failure".into()),
                },
            );
            let events = state.apply_server_message(ServerMessage::SessionAlert {
                session_id: "session-1".into(),
                title: "Finished work".into(),
                kind: AlertKind::TurnComplete,
                detail: None,
            });

            assert!(matches!(
                events.as_slice(),
                [ClientEvent::SessionOutcome {
                    session_id,
                    outcome: TurnOutcome::Completed,
                }, ClientEvent::SessionListChanged] if session_id == "session-1"
            ));
            assert_eq!(
                state.session_turn_outcomes["session-1"],
                TurnOutcome::Completed
            );
            assert_eq!(state.unread_completions.contains("session-1"), !attached);
        }
    }

    #[test]
    fn session_failure_reports_outcome_and_preserves_authoritative_detail() {
        for attached in [false, true] {
            let mut state = ClientState {
                attached_session: attached.then(|| "session-1".into()),
                ..ClientState::default()
            };
            state.session_turn_outcomes.insert(
                "session-1".into(),
                TurnOutcome::Failed {
                    detail: Some("earlier provider error".into()),
                },
            );
            let events = state.apply_server_message(ServerMessage::SessionAlert {
                session_id: "session-1".into(),
                title: "Failed work".into(),
                kind: AlertKind::TurnFailed,
                detail: Some("terminal failure".into()),
            });

            assert!(matches!(
                events.as_slice(),
                [ClientEvent::SessionOutcome {
                    session_id,
                    outcome: TurnOutcome::Failed { detail: Some(detail) },
                }, ClientEvent::SessionListChanged]
                    if session_id == "session-1" && detail == "terminal failure"
            ));
            assert_eq!(
                state.session_turn_outcomes["session-1"],
                TurnOutcome::Failed {
                    detail: Some("terminal failure".into())
                }
            );
            assert_eq!(state.unread_completions.contains("session-1"), !attached);
        }
    }

    #[test]
    fn session_failure_without_detail_reports_saved_provider_error() {
        for prior_error in [None, Some("provider disconnected")] {
            let mut state = ClientState {
                attached_session: Some("session-1".into()),
                ..ClientState::default()
            };
            if let Some(message) = prior_error {
                state.apply_server_message(ServerMessage::ErrorEvent {
                    message: message.into(),
                });
            }
            let events = state.apply_server_message(ServerMessage::SessionAlert {
                session_id: "session-1".into(),
                title: "Failed work".into(),
                kind: AlertKind::TurnFailed,
                detail: None,
            });

            assert!(matches!(
                events.as_slice(),
                [ClientEvent::SessionOutcome {
                    session_id,
                    outcome: TurnOutcome::Failed { detail },
                }, ClientEvent::SessionListChanged]
                    if session_id == "session-1" && detail.as_deref() == prior_error
            ));
            assert_eq!(
                state.session_turn_outcomes["session-1"],
                TurnOutcome::Failed {
                    detail: prior_error.map(str::to_owned)
                }
            );
        }
    }

    #[test]
    fn permission_and_input_alerts_do_not_report_turn_outcomes() {
        let mut state = ClientState::default();
        for kind in [AlertKind::PermissionNeeded, AlertKind::InputNeeded] {
            let events = state.apply_server_message(ServerMessage::SessionAlert {
                session_id: "session-1".into(),
                title: "Needs attention".into(),
                kind,
                detail: Some("required action".into()),
            });
            assert!(events.is_empty());
            assert!(state.session_turn_outcomes.is_empty());
            assert!(state.unread_completions.is_empty());
        }
    }

    #[test]
    fn session_metadata_notifications_reduce_into_shared_state() {
        let mut state = ClientState::default();
        state.session_list.push(SessionInfo {
            session_id: "session-1".into(),
            state: mew_protocol::SessionState::Idle,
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
            first_message: Some("first prompt".into()),
            last_message: None,
        });

        let events = state.apply_server_message(ServerMessage::SessionTitleChanged {
            session_id: "session-1".into(),
            title: "Renamed session".into(),
        });
        assert!(matches!(
            events.as_slice(),
            [ClientEvent::SessionListChanged]
        ));
        assert_eq!(state.session_titles["session-1"], "Renamed session");

        state.apply_server_message(ServerMessage::SessionSummaryChanged {
            session_id: "session-1".into(),
            summary: "A concise summary".into(),
        });
        state.apply_server_message(ServerMessage::SessionActivityChanged {
            session_id: "session-1".into(),
            activity: mew_protocol::SessionState::Running,
            cancelled: false,
        });
        state.apply_server_message(ServerMessage::SessionStatsChanged {
            session_id: "session-1".into(),
            added: 12,
            removed: 3,
            files_changed: 2,
        });
        state.apply_server_message(ServerMessage::SessionAttentionChanged {
            session_id: "session-1".into(),
            pending_permissions: 1,
            pending_questions: 2,
        });
        state.apply_server_message(ServerMessage::FlaggedFilesChanged {
            session_id: "session-1".into(),
            files: vec![FlaggedFileWire {
                path: "src/main.rs".into(),
                reason: Some("important".into()),
            }],
        });

        let info = &state.session_list[0];
        assert_eq!(info.summary.as_deref(), Some("A concise summary"));
        assert_eq!(info.state, mew_protocol::SessionState::Running);
        assert_eq!(
            info.change_stats.as_ref().map(|stats| stats.added),
            Some(12)
        );
        assert_eq!(
            info.change_stats.as_ref().map(|stats| stats.removed),
            Some(3)
        );
        assert_eq!(info.pending_permissions, 1);
        assert_eq!(info.pending_questions, 2);
        assert_eq!(state.session("session-1").unwrap().flagged_files.len(), 1);

        let projects = vec![ProjectInfo {
            path: "/tmp/project".into(),
            display_name: "project".into(),
            session_count: 1,
            last_used_at: Some(1),
            pinned: false,
        }];
        let events = state.apply_server_message(ServerMessage::ProjectList { projects });
        assert!(matches!(
            events.as_slice(),
            [ClientEvent::ProjectListChanged]
        ));
        assert_eq!(state.projects[0].path, "/tmp/project");
    }

    #[test]
    fn slash_results_are_rendered_as_synthetic_assistant_messages() {
        let mut state = ClientState::default();
        session_ready(&mut state);

        let events = state.apply_server_message(ServerMessage::SlashResult {
            text: "compacted".into(),
        });

        assert!(matches!(
            events.as_slice(),
            [ClientEvent::MessageChanged { .. }, ..]
        ));
        let message = state
            .session(state.attached_session.as_deref().unwrap())
            .unwrap()
            .messages
            .last()
            .unwrap();
        assert_eq!(message.role, Role::Assistant);
        assert!(
            matches!(message.parts[0], Part::Text(ref part) if part.text == "compacted" && part.synthetic)
        );
    }

    #[test]
    fn session_usage_changed_updates_state_and_emits_an_event() {
        let mut state = ClientState::default();
        let events = state.apply_server_message(ServerMessage::SessionUsageChanged {
            session_id: "sess-1".into(),
            usage: SessionUsageWire {
                input_tokens: 10,
                output_tokens: 4,
                cache_read_tokens: 2,
                cache_write_tokens: 0,
                cost: 0.5,
                turns: 1,
            },
            context_tokens: Some(9),
        });

        assert!(matches!(
            events.as_slice(),
            [ClientEvent::UsageChanged { session_id }] if session_id == "sess-1"
        ));
        let usage = state.usage("sess-1").unwrap();
        assert_eq!(usage.input_tokens, 10);
        assert_eq!(usage.output_tokens, 4);
        assert_eq!(usage.cost, 0.5);
        assert_eq!(usage.turns, 1);
        assert_eq!(
            state.session("sess-1").unwrap().context_tokens,
            Some(9),
            "usage broadcast must carry the current context reading"
        );
    }

    #[test]
    fn dir_listing_and_workspace_changes_preserve_separate_origins() {
        let mut state = ClientState::default();

        let events = state.apply_server_message(ServerMessage::DirListing {
            session_id: "sess-1".into(),
            path: "src".into(),
            entries: vec![DirEntry {
                name: "main.rs".into(),
                is_dir: false,
                size: Some(12),
            }],
        });
        assert!(matches!(events.as_slice(), [ClientEvent::FileTreeChanged]));
        assert_eq!(state.dir_listing_path.as_deref(), Some("src"));
        assert_eq!(state.dir_listing_session_id.as_deref(), Some("sess-1"));
        assert_eq!(state.dir_listing.len(), 1);
        assert_eq!(state.dir_listing[0].name, "main.rs");

        let events = state.apply_server_message(ServerMessage::FsChanged {
            session_id: "other-session".into(),
            paths: vec!["src/main.rs".into()],
        });
        assert!(
            matches!(events.as_slice(), [ClientEvent::WorkspaceChanged { session_id }] if session_id == "other-session")
        );
        assert_eq!(state.dir_listing_session_id.as_deref(), Some("sess-1"));
    }

    #[test]
    fn review_responses_preserve_payload_and_origin_without_creating_session_state() {
        let mut state = ClientState::default();
        let files = serde_json::from_value(serde_json::json!([{
            "path": "remote.txt", "old_path": null, "status": "Modified",
            "hunks": [{ "old_start": 1, "old_count": 1, "new_start": 1, "new_count": 1,
                "lines": [{ "kind": "Addition", "old_line": null, "new_line": 1, "text": "daemon content" }] }],
            "added": 1, "removed": 0
        }])).unwrap();
        let message = ServerMessage::SessionDiff {
            session_id: "remote-session".into(),
            request_id: "review-1".into(),
            files,
        };
        let encoded = serde_json::to_value(&message).unwrap();
        let events = state.apply_server_message(message);
        let [ClientEvent::SessionDiff {
            session_id,
            request_id,
            files,
        }] = events.as_slice()
        else {
            panic!("review payload missing");
        };
        assert_eq!(session_id, "remote-session");
        assert_eq!(request_id, "review-1");
        assert_eq!(serde_json::to_value(files).unwrap(), encoded["files"]);
        assert!(state.sessions.is_empty());

        let events = state.apply_server_message(ServerMessage::SessionDiffError {
            session_id: "remote-session".into(),
            request_id: "review-2".into(),
            message: "cannot read repository".into(),
        });
        assert!(
            matches!(events.as_slice(), [ClientEvent::SessionDiffError { session_id, request_id, message }] if session_id == "remote-session" && request_id == "review-2" && message == "cannot read repository")
        );
        assert!(state.sessions.is_empty());
    }
}
