//! Session manager and shared session state for the daemon.
//!
//! A session is owned by the daemon, not by a connection. Multiple clients can
//! attach to the same session; events are broadcast to all attached clients.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::{oneshot, Mutex};
use tokio_util::sync::CancellationToken;

use mew_agent::{Agent, GoalDecision};
use mew_hooks::PermissionDecision;
use mew_message::{Message, ProviderEventWire};
use mew_protocol::{ServerMessage, SessionInfo, SessionState};

use crate::history::{HistoryIndex, HistorySnapshot};
use crate::projects::ProjectPinsStore;

pub struct PendingRequest<T> {
    pub sender: oneshot::Sender<T>,
    pub message: ServerMessage,
}
use crate::{AgentBuildParams, AgentBuilder, ClientSender, ModelLister, ModelSwitcher};

/// Error returned when attaching to a session fails.
#[derive(Debug)]
pub enum AttachError {
    NotFound,
    NotTopLevel,
    InUse,
    BuildAgent(anyhow::Error),
}

impl fmt::Display for AttachError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AttachError::NotFound => write!(f, "session not found"),
            AttachError::NotTopLevel => write!(f, "only top-level sessions can be attached"),
            AttachError::InUse => write!(f, "session is open in another daemon"),
            AttachError::BuildAgent(e) => write!(f, "failed to build agent: {e}"),
        }
    }
}

impl std::error::Error for AttachError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AttachError::BuildAgent(e) => Some(e.as_ref()),
            _ => None,
        }
    }
}

impl From<anyhow::Error> for AttachError {
    fn from(e: anyhow::Error) -> Self {
        AttachError::BuildAgent(e)
    }
}

const MAX_PROMPT_RECEIPTS: usize = 256;

pub(crate) struct PromptReceipts {
    entries: HashMap<String, (mew_protocol::PromptStatus, Option<String>)>,
    order: VecDeque<String>,
}

impl PromptReceipts {
    pub(crate) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub(crate) fn get(&self, id: &str) -> Option<&(mew_protocol::PromptStatus, Option<String>)> {
        self.entries.get(id)
    }

    pub(crate) fn insert(
        &mut self,
        id: String,
        value: (mew_protocol::PromptStatus, Option<String>),
    ) {
        if let Some(existing) = self.entries.get_mut(&id) {
            *existing = value;
            return;
        }
        while self.entries.len() >= MAX_PROMPT_RECEIPTS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(id.clone());
        self.entries.insert(id, value);
    }

    pub(crate) fn extend_accepted(&mut self, ids: impl IntoIterator<Item = String>) {
        for id in ids {
            self.insert(id, (mew_protocol::PromptStatus::Accepted, None));
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

type FileStamp = Option<(Option<std::time::SystemTime>, u64)>;

#[derive(Clone, PartialEq, Eq)]
struct IdleSessionStamp {
    meta: FileStamp,
    policy: FileStamp,
    jsonl: FileStamp,
}

struct CachedIdleSession {
    stamp: IdleSessionStamp,
    is_child: bool,
    info: Option<SessionInfo>,
}

async fn file_stamp(path: &std::path::Path) -> FileStamp {
    tokio::fs::metadata(path)
        .await
        .ok()
        .map(|m| (m.modified().ok(), m.len()))
}

/// One active session. Shared between all attached client connections.
pub struct Session {
    pub id: String,
    /// The single agent for this session. Cloned for each turn; mutated in
    /// place for model switches.
    pub agent: Mutex<Agent>,
    history_index: Mutex<Arc<HistoryIndex>>,
    pub browser_access: mew_tools::browser::BrowserAccess,
    /// Ensures only one turn or model switch runs at a time.
    pub turn_lock: Arc<Mutex<()>>,
    pub(crate) provider_replay: Mutex<ProviderReplay>,
    pub(crate) activity: Mutex<crate::activity::SessionActivity>,
    pub(crate) job_observers: Mutex<HashMap<String, tokio::task::AbortHandle>>,
    pub(crate) prompt_receipts: Mutex<PromptReceipts>,
    /// Broadcast targets: (client_id, sender, kind) per attached client.
    pub clients: Mutex<Vec<(u64, ClientSender, mew_protocol::ClientKind)>>,
    /// Observers subscribed to live per-token events for this child session:
    /// `observer_id -> (parent_session_id, sender)`.
    pub(crate) child_observers: Mutex<HashMap<u64, (String, ClientSender)>>,
    pub(crate) last_usage: Mutex<Option<mew_protocol::SessionUsageWire>>,
    pub(crate) last_context_tokens: Mutex<Option<u64>>,
    /// Pending permission / workspace-permission / subagent-permission requests.
    pub pending_permissions: Mutex<HashMap<String, PendingRequest<PermissionDecision>>>,
    /// Pending ask-user requests.
    pub pending_ask_user: Mutex<HashMap<String, PendingRequest<Vec<String>>>>,
    /// Pending goal-proposal requests (from `propose_goal`).
    pub pending_goal_proposals: Mutex<HashMap<String, PendingRequest<GoalDecision>>>,
    /// Ordered queue of pending follow-up messages owned by the daemon.
    pub queued_messages: Mutex<VecDeque<mew_protocol::QueuedMessageWire>>,
    /// Serializes request publication, attach replay, responses and cancellation.
    pub(crate) pending_action_lock: Mutex<()>,
    /// Monotonically increasing IDs for both clients and permission requests.
    pub next_id: AtomicU64,
    /// Token for the turn currently in progress, if any.
    pub current_turn_cancel: Mutex<Option<CancellationToken>>,
    /// Current model/provider display IDs for SessionReady.
    pub model: Mutex<Option<String>>,
    pub provider: Mutex<Option<String>>,
    /// Whether a title has been generated for this session.
    pub title_generated: Mutex<bool>,
    /// True when a turn is in progress. Used for the session-rail running indicator.
    pub is_running: Mutex<bool>,
    /// True while context compaction is actively running on this session.
    pub is_compacting: Mutex<bool>,
    /// Prevent duplicate background summary requests for one session.
    pub summary_running: AtomicBool,
    /// Sessions root directory (for meta persistence).
    pub session_dir: PathBuf,
    /// True if this session uses an isolated per-session scratch workspace.
    pub scratch: bool,
    // Keep the lease until the runtime and its current operations release it.
    writer_lease: Option<mew_session::WriterLease>,
}

impl Session {
    pub(crate) async fn subagent_transcript_root(&self, child_session_id: &str) -> Result<PathBuf> {
        let is_valid_id = ulid::Ulid::from_string(child_session_id)
            .is_ok_and(|id| id.to_string() == child_session_id)
            || child_session_id
                .strip_prefix("sess_")
                .and_then(|s| ulid::Ulid::from_string(s).ok())
                .is_some_and(|id| format!("sess_{id}") == child_session_id);
        anyhow::ensure!(is_valid_id, "invalid child session ID");
        let recorded_parent = self.agent.lock().await.session_id.to_string();
        let mut parent = None;
        // Both parent folder conventions require recorded child membership.
        for id in [recorded_parent, self.id.clone()] {
            let meta = mew_session::Meta::read(&self.session_dir, &id)
                .await
                .context("read parent session metadata")?;
            if meta.as_ref().is_some_and(|meta| {
                meta.id == id
                    && meta
                        .children_session_ids
                        .iter()
                        .any(|child| child == child_session_id)
            }) {
                parent = Some(id);
                break;
            }
        }
        let parent = parent.context("not a registered child of the attached parent")?;
        let subagents_dir = self.session_dir.join(&parent).join("subagents");
        if let Some(meta) = mew_session::Meta::read(&subagents_dir, child_session_id)
            .await
            .context("read child session metadata")?
        {
            anyhow::ensure!(
                meta.id == child_session_id && meta.parent_session_id.as_deref() == Some(&parent),
                "child metadata does not match the attached parent"
            );
            return Ok(subagents_dir);
        }
        // Persistent child sessions live at the top level of session_dir.
        let meta = mew_session::Meta::read(&self.session_dir, child_session_id)
            .await
            .context("read child session metadata")?
            .context("missing child session metadata")?;
        anyhow::ensure!(
            meta.id == child_session_id && meta.parent_session_id.as_deref() == Some(&parent),
            "child metadata does not match the attached parent"
        );
        Ok(self.session_dir.clone())
    }

    pub(crate) async fn subagent_history(
        &self,
        child_session_id: &str,
    ) -> Result<Vec<mew_message::Message>> {
        let children = self.subagent_transcript_root(child_session_id).await?;
        let mut transcript =
            tokio::fs::File::open(children.join(child_session_id).join("session.jsonl"))
                .await
                .context("read child transcript")?
                .take((crate::HISTORY_PAGE_MAX_BYTES + 1) as u64);
        let mut data = Vec::new();
        transcript
            .read_to_end(&mut data)
            .await
            .context("read child transcript")?;
        anyhow::ensure!(
            data.len() <= crate::HISTORY_PAGE_MAX_BYTES,
            "worker history exceeds the response size limit (8 MiB)"
        );
        // A live writer can expose an incomplete final append before its newline.
        let last_record = data
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |index| index + 1);
        let complete = if last_record < data.len()
            && serde_json::from_slice::<serde::de::IgnoredAny>(&data[last_record..])
                .is_err_and(|error| error.is_eof())
        {
            &data[..last_record]
        } else {
            &data
        };
        let complete = std::str::from_utf8(complete).context("invalid child transcript record")?;
        mew_session::decode_messages(complete).context("invalid child transcript record")
    }

    pub(crate) async fn update_todo(
        &self,
        edit: mew_protocol::TodoEdit,
    ) -> Result<Vec<mew_protocol::Todo>> {
        let status = mew_agent::TodoStatus::parse(&edit.status).context("invalid todo status")?;
        let expected_status = mew_agent::TodoStatus::parse(&edit.expected_status)
            .context("invalid original todo status")?;
        anyhow::ensure!(
            !edit.content.trim().is_empty(),
            "todo content cannot be empty"
        );
        let (todos, path) = {
            let agent = self.agent.lock().await;
            (agent.todos.clone(), agent.todos_path.clone())
        };
        let path = path.context("session cannot persist todo edits")?;
        let mut list = todos.lock().await;
        let original = list.get(edit.todo_id).context("todo no longer exists")?;
        anyhow::ensure!(
            original.content == edit.expected_content && original.status == expected_status,
            "todo changed while editing; reopen it before saving"
        );
        let mut updated = list.clone();
        updated
            .update(edit.todo_id, Some(edit.content), Some(status))
            .map_err(anyhow::Error::msg)?;
        updated
            .save(&path)
            .await
            .map_err(anyhow::Error::msg)
            .context("could not persist todo edit")?;
        *list = updated;
        let snapshot = wire_todos(&list.items);
        self.broadcast(ServerMessage::TodosUpdated {
            todos: snapshot.clone(),
        })
        .await;
        Ok(snapshot)
    }

    /// Delayed agent events publish the latest list, never an older tool snapshot.
    pub(crate) async fn broadcast_todos(&self) {
        let todos = self.agent.lock().await.todos.clone();
        let list = todos.lock().await;
        self.broadcast(ServerMessage::TodosUpdated {
            todos: wire_todos(&list.items),
        })
        .await;
    }

    pub(crate) async fn send_todos(&self, sender: &ClientSender) {
        let todos = self.agent.lock().await.todos.clone();
        let list = todos.lock().await;
        let _ = sender.send(ServerMessage::TodosUpdated {
            todos: wire_todos(&list.items),
        });
    }
    /// Path of the transcript this session appends to, when it is persisted.
    pub(crate) async fn transcript_path(&self) -> Option<PathBuf> {
        let writer = self.agent.lock().await.session.clone()?;
        let path = writer.lock().await.path().clone();
        Some(path)
    }

    /// Snapshot transcript positions through the current stable log boundary.
    pub(crate) async fn history(&self) -> Result<HistorySnapshot> {
        let (writer, messages) = {
            let agent = self.agent.lock().await;
            (agent.session.clone(), agent.messages.clone())
        };
        let Some(writer) = writer else {
            return Ok(HistorySnapshot::new(None, Arc::default(), messages).await);
        };

        let mut index = self.history_index.lock().await;
        let (mut file, metadata) = {
            let writer = writer.lock().await;
            let file = tokio::fs::File::open(writer.path())
                .await
                .context("open session transcript")?;
            let metadata = file.metadata().await.context("stat session transcript")?;
            (file, metadata)
        };
        HistoryIndex::refresh(&mut index, &mut file, &metadata)
            .await
            .context("read session transcript")?;
        let snapshot = index.clone();
        drop(index);
        Ok(HistorySnapshot::new(Some(file), snapshot, messages).await)
    }

    pub(crate) async fn policy(&self, agent: &Agent) -> mew_session::SessionPolicy {
        mew_session::SessionPolicy {
            model: self.model.lock().await.clone(),
            provider: self.provider.lock().await.clone(),
            persona: agent.persona_name.clone(),
            thinking_variant: agent.active_thinking_variant().map(str::to_owned),
            permission_mode: agent.permission_mode().id().to_owned(),
        }
    }

    pub(crate) async fn save_policy(&self, policy: &mew_session::SessionPolicy) -> Result<()> {
        mew_session::write_policy(&self.session_dir, &self.id, policy)
            .await
            .context("save session policy")
    }

    pub fn new(
        id: String,
        agent: Agent,
        model: Option<String>,
        provider: Option<String>,
        session_dir: PathBuf,
    ) -> Self {
        Self {
            id,
            browser_access: agent.browser_access.clone(),
            agent: Mutex::new(agent),
            history_index: Mutex::default(),
            turn_lock: Arc::new(Mutex::new(())),
            provider_replay: Mutex::new(ProviderReplay::default()),
            activity: Mutex::new(crate::activity::SessionActivity::default()),
            job_observers: Mutex::new(HashMap::new()),
            prompt_receipts: Mutex::new(PromptReceipts::new()),
            clients: Mutex::new(Vec::new()),
            child_observers: Mutex::new(HashMap::new()),
            last_usage: Mutex::new(None),
            last_context_tokens: Mutex::new(None),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_ask_user: Mutex::new(HashMap::new()),
            pending_goal_proposals: Mutex::new(HashMap::new()),
            queued_messages: Mutex::new(VecDeque::new()),
            pending_action_lock: Mutex::new(()),
            next_id: AtomicU64::new(1),
            current_turn_cancel: Mutex::new(None),
            model: Mutex::new(model),
            provider: Mutex::new(provider),
            title_generated: Mutex::new(false),
            is_running: Mutex::new(false),
            is_compacting: Mutex::new(false),
            summary_running: AtomicBool::new(false),
            session_dir,
            scratch: false,
            writer_lease: None,
        }
    }

    /// Get a display title for this session (custom title > summary > id).
    pub async fn display_title(&self) -> String {
        let agent = self.agent.lock().await;
        if let Some(meta) = agent.session_meta().await {
            if let Some(title) = &meta.custom_title {
                return title.clone();
            }
            if let Some(summary) = &meta.summary {
                return summary.clone();
            }
        }
        self.id.clone()
    }

    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn next_request_id(&self) -> String {
        ulid::Ulid::new().to_string()
    }

    /// Attach a client sender. Returns (client_id, was_first_client).
    pub async fn attach_client(
        &self,
        sender: ClientSender,
        client_kind: mew_protocol::ClientKind,
    ) -> (u64, bool) {
        let mut clients = self.clients.lock().await;
        let was_first = clients.is_empty();
        let client_id = self.next_id();
        clients.push((client_id, sender, client_kind));
        (client_id, was_first)
    }

    /// Confirm ownership before exposing the client to implicit session events.
    pub(crate) async fn attach_client_ready(
        &self,
        sender: ClientSender,
        client_kind: mew_protocol::ClientKind,
        ready: ServerMessage,
    ) -> (u64, bool) {
        let mut clients = self.clients.lock().await;
        let was_first = clients.is_empty();
        let client_id = self.next_id();
        let _ = sender.send(ready);
        clients.push((client_id, sender, client_kind));
        (client_id, was_first)
    }

    /// Detach a client by id. Returns true if this was the last client.
    pub async fn detach_client(&self, client_id: u64) -> bool {
        let mut clients = self.clients.lock().await;
        clients.retain(|(id, _, _)| *id != client_id);
        clients.is_empty()
    }

    pub async fn client_count(&self) -> usize {
        self.clients.lock().await.len()
    }

    async fn has_running_jobs(&self) -> bool {
        let agent = self.agent.lock().await;
        let jobs = agent.shell_jobs.lock().await;
        for job in jobs.values() {
            if !job.state.lock().await.is_terminal() {
                return true;
            }
        }
        false
    }

    /// Return the clients already attached to this session, excluding one
    /// connection that is about to receive the snapshot directly.
    pub async fn client_presence_except(
        &self,
        excluded_client_id: u64,
    ) -> Vec<(u64, mew_protocol::ClientKind)> {
        self.clients
            .lock()
            .await
            .iter()
            .filter(|(client_id, _, _)| *client_id != excluded_client_id)
            .map(|(client_id, _, client_kind)| (*client_id, *client_kind))
            .collect()
    }

    /// Notify the other attached clients that a connection joined.
    pub(crate) async fn notify_client_attached(
        &self,
        client_id: u64,
        client_kind: mew_protocol::ClientKind,
    ) {
        self.clients.lock().await.retain(|(id, sender, _)| {
            *id == client_id
                || sender
                    .send(ServerMessage::ClientAttached {
                        client_id,
                        client_kind,
                    })
                    .is_ok()
        });
    }

    /// Forward a live provider event to any clients observing this child
    /// session via its parent session. Fast-path no-op when unsubscribed.
    /// Encodes once per distinct parent ID and drops on backpressure without
    /// cancelling the subscriber's primary WebSocket connection.
    pub(crate) async fn broadcast_to_child_observers(&self, event: mew_message::ProviderEventWire) {
        let targets: Vec<(u64, String, ClientSender)> = {
            let guard = self.child_observers.lock().await;
            if guard.is_empty() {
                return;
            }
            guard
                .iter()
                .map(|(id, (parent_id, sender))| (*id, parent_id.clone(), sender.clone()))
                .collect()
        };
        let mut encoded_by_parent: HashMap<String, Arc<str>> = HashMap::new();
        let mut dead = Vec::new();
        for (observer_id, parent_id, sender) in targets {
            let json = match encoded_by_parent.get(&parent_id) {
                Some(existing) => Arc::clone(existing),
                None => {
                    let msg = ServerMessage::ChildSessionStream {
                        session_id: parent_id.clone(),
                        child_session_id: self.id.clone(),
                        event: event.clone(),
                    };
                    let Ok(encoded) = mew_protocol::encode_json(&msg) else {
                        continue;
                    };
                    let arc: Arc<str> = Arc::from(encoded);
                    encoded_by_parent.insert(parent_id, Arc::clone(&arc));
                    arc
                }
            };
            if !sender.try_send_encoded_droppable(json) {
                dead.push(observer_id);
            }
        }
        if !dead.is_empty() {
            let mut guard = self.child_observers.lock().await;
            for id in dead {
                guard.remove(&id);
            }
        }
    }

    /// Broadcast a message to all attached clients. Removes any sender that fails.
    pub async fn broadcast(&self, mut msg: ServerMessage) {
        if let ServerMessage::Provider {
            event: mew_message::ProviderEventWire::MessageEnd { usage, cost, .. },
        } = &msg
        {
            let mut cached = self.last_usage.lock().await;
            let totals = cached.get_or_insert_with(Default::default);
            totals.input_tokens = totals.input_tokens.saturating_add(usage.input as u64);
            totals.output_tokens = totals.output_tokens.saturating_add(usage.output as u64);
            totals.cache_read_tokens = totals
                .cache_read_tokens
                .saturating_add(usage.cache_read as u64);
            totals.cache_write_tokens = totals
                .cache_write_tokens
                .saturating_add(usage.cache_write as u64);
            totals.cost += cost;
            if usage.input > 0 {
                *self.last_context_tokens.lock().await = Some(usage.input as u64);
            }
        }
        if let ServerMessage::SessionUsageChanged {
            session_id,
            usage,
            context_tokens,
        } = &msg
        {
            if session_id == &self.id {
                *self.last_usage.lock().await = Some(usage.clone());
                *self.last_context_tokens.lock().await = *context_tokens;
            }
        }
        let _provider_publication = match &msg {
            ServerMessage::Provider { event } => {
                let mut replay = self.provider_replay.lock().await;
                replay.record(event);
                Some(replay)
            }
            ServerMessage::NestedToolStart { .. } | ServerMessage::NestedToolEnd { .. } => {
                let mut replay = self.provider_replay.lock().await;
                replay.nested.push(msg.clone());
                Some(replay)
            }
            ServerMessage::PartUpdated {
                part_id,
                part: mew_message::Part::ToolCall(_),
            } => {
                let mut replay = self.provider_replay.lock().await;
                if let Some(existing) = replay.tool_updates.iter_mut().find(|update| {
                    matches!(update, ServerMessage::PartUpdated { part_id: id, .. } if id == part_id)
                }) {
                    *existing = msg.clone();
                } else {
                    replay.tool_updates.push(msg.clone());
                }
                Some(replay)
            }
            ServerMessage::ErrorEvent { .. } => {
                let mut replay = self.provider_replay.lock().await;
                replay.clear();
                Some(replay)
            }
            _ => None,
        };
        let mut activity = if matches!(
            &msg,
            ServerMessage::SubagentStart { .. }
                | ServerMessage::SubagentStatus { .. }
                | ServerMessage::SubagentEnd { .. }
                | ServerMessage::JobUpdate { .. }
        ) {
            Some(self.activity.lock().await)
        } else {
            None
        };
        if let Some(activity) = activity.as_mut() {
            if !activity.apply(&mut msg) {
                return;
            }
        }
        let encoded: Option<Arc<str>> = {
            let clients = self.clients.lock().await;
            if clients.is_empty() {
                None
            } else {
                match mew_protocol::encode_json(&msg) {
                    Ok(json) => Some(Arc::from(json)),
                    Err(_) => {
                        return;
                    }
                }
            }
        };
        let Some(encoded) = encoded else {
            return;
        };
        let mut clients = self.clients.lock().await;
        clients.retain(|(_, sender, _)| sender.send_encoded(Arc::clone(&encoded)).is_ok());
    }

    /// Cancel the current turn, if any. Also drains pending requests so the
    /// agent loop unblocks if it was waiting on a permission/ask-user oneshot.
    pub async fn cancel_turn(&self) {
        let _actions = self.pending_action_lock.lock().await;
        if let Some(token) = self.current_turn_cancel.lock().await.as_ref() {
            token.cancel();
        }
        let permissions = std::mem::take(&mut *self.pending_permissions.lock().await);
        let questions = std::mem::take(&mut *self.pending_ask_user.lock().await);
        let goals = std::mem::take(&mut *self.pending_goal_proposals.lock().await);
        for request_id in permissions
            .keys()
            .chain(questions.keys())
            .chain(goals.keys())
        {
            self.broadcast(ServerMessage::RequestResolved {
                request_id: request_id.clone(),
            })
            .await;
        }
        self.broadcast(ServerMessage::SessionAttentionChanged {
            session_id: self.id.clone(),
            pending_permissions: 0,
            pending_questions: 0,
        })
        .await;
    }

    /// Count of pending requests that need a user answer: `ask_user_question`,
    /// and `propose_goal` approvals. Both surface as
    /// "questions" in the session attention badge.
    pub async fn pending_questions_count(&self) -> u32 {
        let asks = self.pending_ask_user.lock().await.len();
        let goals = self.pending_goal_proposals.lock().await.len();
        (asks + goals) as u32
    }
}

/// The events needed to render the current provider response from its start.
/// Drop the replay once that response is available through ordinary history.
#[derive(Default)]
pub(crate) struct ProviderReplay {
    provider: Vec<ProviderEventWire>,
    tool_updates: Vec<ServerMessage>,
    nested: Vec<ServerMessage>,
}

impl ProviderReplay {
    fn record(&mut self, event: &ProviderEventWire) {
        match event {
            ProviderEventWire::MessageEnd { .. } | ProviderEventWire::Error(_) => {
                self.provider.clear()
            }
            ProviderEventWire::RetryWait { .. } => {}
            ProviderEventWire::PartStart { part }
                if self.provider.is_empty() && !matches!(part, mew_message::Part::Artifact(_)) =>
            {
                // The previous tool batch is already in session history.
                self.tool_updates.clear();
                self.nested.clear();
                self.provider.push(event.clone());
            }
            ProviderEventWire::PartDelta {
                part_id,
                field,
                delta,
            } => {
                if let Some(ProviderEventWire::PartDelta {
                    part_id: previous_id,
                    field: previous_field,
                    delta: previous_delta,
                }) = self.provider.last_mut()
                {
                    if previous_id == part_id && previous_field == field {
                        previous_delta.push_str(delta);
                        return;
                    }
                }
                self.provider.push(event.clone());
            }
            _ => self.provider.push(event.clone()),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.provider.clear();
        self.tool_updates.clear();
        self.nested.clear();
    }

    pub(crate) fn present_in(&self, history: &[Message]) -> bool {
        let first_part = self.provider.iter().find_map(|event| match event {
            ProviderEventWire::PartStart { part } => Some(part.id()),
            _ => None,
        });
        // The agent may have persisted MessageEnd before the event reached the
        // daemon's publisher. The history page already contains that reply.
        first_part.is_some_and(|id| {
            history
                .iter()
                .any(|message| message.parts.iter().any(|part| part.id() == id))
        })
    }

    pub(crate) fn send(&self, client: &ClientSender) {
        for event in &self.provider {
            let _ = client.send(ServerMessage::Provider {
                event: event.clone(),
            });
        }
    }

    pub(crate) fn send_tool_activity(&self, client: &ClientSender) {
        for event in &self.tool_updates {
            let _ = client.send(event.clone());
        }
        for event in &self.nested {
            let _ = client.send(event.clone());
        }
    }
}

fn wire_todos(todos: &[mew_agent::Todo]) -> Vec<mew_protocol::Todo> {
    todos
        .iter()
        .map(|todo| mew_protocol::Todo {
            id: todo.id,
            content: todo.content.clone(),
            status: todo.status.as_str().into(),
            depends_on: todo.depends_on.clone(),
        })
        .collect()
}

#[derive(serde::Serialize, serde::Deserialize)]
struct AutomationSettings {
    auto_title_enabled: bool,
    auto_summary_enabled: bool,
}

impl Default for AutomationSettings {
    fn default() -> Self {
        Self {
            auto_title_enabled: true,
            auto_summary_enabled: true,
        }
    }
}

/// Cleanup callbacks invoked when shutting down daemon-hosted extensions.
pub type ExtensionCleanupFn = Box<dyn FnOnce() + Send>;

/// Owns all active sessions.
pub struct SessionManager {
    pub(crate) builder: AgentBuilder,
    pub(crate) switcher: Option<ModelSwitcher>,
    pub(crate) lister: Option<ModelLister>,
    pub(crate) model_list_cache: Mutex<Option<(std::time::Instant, Vec<mew_protocol::ModelInfo>)>>,
    pub(crate) session_dir: PathBuf,
    pub(crate) project_pins: Arc<ProjectPinsStore>,
    pub(crate) active: Mutex<HashMap<String, Arc<Session>>>,
    idle_list_cache: Mutex<HashMap<String, CachedIdleSession>>,
    python_sessions: Mutex<HashMap<String, mew_agent::PythonSession>>,
    python_cache: std::sync::OnceLock<mew_agent::PythonWorkerCache>,
    workspace_watchers: std::sync::Mutex<HashMap<PathBuf, Arc<WorkspaceWatchEntry>>>,
    loading: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub(crate) defaults_lock: Mutex<()>,
    pub remote_devices: std::sync::OnceLock<crate::remote::RemoteDeviceManager>,
    pub remote_controller: std::sync::OnceLock<Arc<dyn crate::remote::RemoteAccessController>>,
    pub terminal_manager: Arc<crate::terminal::TerminalManager>,
    pub(crate) settings_changed: tokio::sync::watch::Sender<()>,
    pub(crate) auto_title_enabled: tokio::sync::watch::Sender<bool>,
    pub(crate) auto_summary_enabled: tokio::sync::watch::Sender<bool>,
    pub(crate) automation_initialized: AtomicBool,
    pub(crate) idle_summary_started: AtomicBool,
    automation_lock: Mutex<()>,
    pub(crate) automation_error: Option<String>,
    pub(crate) web_search: tokio::sync::watch::Sender<mew_config::WebSearchConfig>,
    web_search_lock: Mutex<()>,
    pub(crate) router: tokio::sync::watch::Sender<mew_protocol::RouterInfo>,
    router_lock: Mutex<()>,
    pub extension_events: Arc<std::sync::OnceLock<crate::control::DaemonEventCallback>>,
    pub extension_dispatcher: Arc<std::sync::OnceLock<Arc<dyn mew_hooks::Dispatcher>>>,
    pub extension_cleanup: Arc<std::sync::Mutex<Vec<ExtensionCleanupFn>>>,
    #[cfg(test)]
    pub(crate) settings_operation_started: tokio::sync::Notify,
    #[cfg(test)]
    pub(crate) revocation_commit_hook: std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

pub(crate) struct WorkspaceWatchEntry {
    pub(crate) cancel: CancellationToken,
    pub(crate) subscribers: std::sync::Mutex<Vec<(u64, std::sync::Weak<Session>)>>,
    next_sub_id: std::sync::atomic::AtomicU64,
}

impl WorkspaceWatchEntry {
    pub(crate) fn live_sessions(&self) -> Vec<Arc<Session>> {
        let mut subscribers = self.subscribers.lock().expect("workspace subscribers lock");
        let mut seen = std::collections::HashSet::new();
        let mut live = Vec::new();
        subscribers.retain(|(_, weak)| {
            if let Some(session) = weak.upgrade() {
                if seen.insert(session.id.clone()) {
                    live.push(session);
                }
                true
            } else {
                false
            }
        });
        live
    }
}

pub(crate) struct WorkspaceWatchGuard {
    manager: std::sync::Weak<SessionManager>,
    root: PathBuf,
    entry: Arc<WorkspaceWatchEntry>,
    sub_id: u64,
}

impl WorkspaceWatchGuard {
    pub(crate) fn cancel(self) {
        drop(self);
    }
}

impl Drop for WorkspaceWatchGuard {
    fn drop(&mut self) {
        let empty = {
            let mut subscribers = self
                .entry
                .subscribers
                .lock()
                .expect("workspace subscribers lock");
            subscribers.retain(|(id, _)| *id != self.sub_id);
            subscribers.is_empty()
        };
        if empty {
            self.entry.cancel.cancel();
            if let Some(manager) = self.manager.upgrade() {
                let mut watchers = manager
                    .workspace_watchers
                    .lock()
                    .expect("workspace watchers lock");
                if watchers
                    .get(&self.root)
                    .is_some_and(|current| Arc::ptr_eq(current, &self.entry))
                {
                    watchers.remove(&self.root);
                }
            }
        }
    }
}

impl SessionManager {
    /// Subscribe `session` to a shared poller for `root`.
    /// Returns `(guard, Some((entry, cancel)))` when the caller should spawn a
    /// new watcher task, or `(guard, None)` when reusing an active one.
    pub(crate) fn subscribe_workspace_watch(
        self: &Arc<Self>,
        session: &Arc<Session>,
        root: PathBuf,
    ) -> (
        WorkspaceWatchGuard,
        Option<(Arc<WorkspaceWatchEntry>, CancellationToken)>,
    ) {
        let canonical = std::fs::canonicalize(&root).unwrap_or(root);
        let mut watchers = self
            .workspace_watchers
            .lock()
            .expect("workspace watchers lock");
        let (entry, spawn) = match watchers.get(&canonical) {
            Some(existing) if !existing.cancel.is_cancelled() => (existing.clone(), None),
            _ => {
                let cancel = CancellationToken::new();
                let entry = Arc::new(WorkspaceWatchEntry {
                    cancel: cancel.clone(),
                    subscribers: std::sync::Mutex::new(Vec::new()),
                    next_sub_id: std::sync::atomic::AtomicU64::new(1),
                });
                watchers.insert(canonical.clone(), entry.clone());
                (entry.clone(), Some((entry, cancel)))
            }
        };
        let sub_id = entry
            .next_sub_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        entry
            .subscribers
            .lock()
            .expect("workspace subscribers lock")
            .push((sub_id, Arc::downgrade(session)));
        drop(watchers);
        let guard = WorkspaceWatchGuard {
            manager: Arc::downgrade(self),
            root: canonical,
            entry,
            sub_id,
        };
        (guard, spawn)
    }

    pub(crate) async fn set_automation(
        &self,
        title: Option<bool>,
        summary: Option<bool>,
        only_uninitialized: bool,
        authorization: Option<crate::RemoteAuthorization>,
    ) -> Result<()> {
        let _guard = self.automation_lock.lock().await;
        if let Some(error) = &self.automation_error {
            anyhow::bail!("could not read saved automation settings: {error}");
        }
        let path = self.session_dir.join("automation-settings.json");
        let settings = tokio::task::spawn_blocking(move || -> Result<AutomationSettings> {
            let _file_lock = crate::remote::acquire_file_lock(&path)?;
            if let Some(authorization) = authorization {
                authorization.require_control()?;
            }
            let existing = match std::fs::read(&path) {
                Ok(bytes) => Some(serde_json::from_slice::<AutomationSettings>(&bytes)?),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            if only_uninitialized {
                if let Some(settings) = existing {
                    return Ok(settings);
                }
            }
            let mut settings = existing.unwrap_or_default();
            if let Some(value) = title {
                settings.auto_title_enabled = value;
            }
            if let Some(value) = summary {
                settings.auto_summary_enabled = value;
            }
            let temp = path.with_extension("json.tmp");
            std::fs::write(&temp, serde_json::to_vec(&settings)?)?;
            std::fs::rename(temp, path)?;
            Ok(settings)
        })
        .await??;
        self.automation_initialized.store(true, Ordering::Release);
        if *self.auto_title_enabled.borrow() != settings.auto_title_enabled {
            self.auto_title_enabled
                .send_replace(settings.auto_title_enabled);
        }
        if *self.auto_summary_enabled.borrow() != settings.auto_summary_enabled {
            self.auto_summary_enabled
                .send_replace(settings.auto_summary_enabled);
        }
        self.settings_changed.send_replace(());
        Ok(())
    }

    /// Current `[web_search]` settings as the daemon sees them, plus whether
    /// each provider's api key resolves right now. `configured` is computed
    /// live so the UI can explain a missing tool without a daemon restart
    /// after a key is added.
    pub(crate) fn web_search_info(&self) -> mew_protocol::WebSearchInfo {
        use mew_tools::tools::web_search::SearchProvider;
        mew_protocol::WebSearchInfo {
            enabled: self.web_search.borrow().enabled,
            provider: self.web_search.borrow().provider.id().to_owned(),
            providers: SearchProvider::ALL
                .iter()
                .map(|provider| mew_protocol::WebSearchProviderInfo {
                    id: provider.id().to_owned(),
                    configured: mew_config::get_credential(provider.credential_ref()).is_ok(),
                })
                .collect(),
        }
    }

    /// Seed or replace the live `[web_search]` settings. Called once at
    /// startup from `config.toml` and again after the UI writes a change.
    /// Applies to sessions built afterwards; existing agents keep the tool
    /// set they were built with.
    pub fn set_web_search_config(&self, config: mew_config::WebSearchConfig) {
        self.web_search.send_replace(config);
    }

    /// Apply a partial `[web_search]` update to `config.toml` and make it live.
    /// Remote peers need control scope. The returned snapshot reflects the
    /// file after the write.
    pub(crate) async fn apply_web_search_settings(
        &self,
        enabled: Option<bool>,
        provider: Option<mew_tools::tools::web_search::SearchProvider>,
        authorization: Option<crate::RemoteAuthorization>,
    ) -> Result<mew_protocol::WebSearchInfo> {
        self.apply_web_search_settings_at(
            &mew_config::config_file_path(),
            enabled,
            provider,
            authorization,
        )
        .await
    }

    pub(crate) async fn apply_web_search_settings_at(
        &self,
        config_path: &std::path::Path,
        enabled: Option<bool>,
        provider: Option<mew_tools::tools::web_search::SearchProvider>,
        authorization: Option<crate::RemoteAuthorization>,
    ) -> Result<mew_protocol::WebSearchInfo> {
        let _guard = self.web_search_lock.lock().await;
        let config_path = config_path.to_path_buf();
        let config = tokio::task::spawn_blocking(move || -> Result<mew_config::WebSearchConfig> {
            if let Some(authorization) = authorization {
                authorization.require_control()?;
            }
            Ok(mew_config::update_web_search_at(
                &config_path,
                enabled,
                provider,
            )?)
        })
        .await??;
        self.web_search.send_replace(config);
        self.settings_changed.send_replace(());
        Ok(self.web_search_info())
    }

    /// Current router model-size tiers.
    pub(crate) fn router_info(&self) -> mew_protocol::RouterInfo {
        self.router.borrow().clone()
    }

    /// Seed or replace the live router settings. Called at startup from
    /// `config.toml` and after each ui write. Applies to sessions built
    /// afterwards, like the web-search settings.
    pub fn set_router_config(&self, router: mew_protocol::RouterInfo) {
        self.router.send_replace(router);
    }

    /// Write the three model-size tiers to `config.toml` and make them live.
    pub(crate) async fn apply_router_tiers(
        &self,
        provider: String,
        nano: String,
        micro: String,
        deci: String,
        authorization: Option<crate::RemoteAuthorization>,
    ) -> Result<mew_protocol::RouterInfo> {
        self.apply_router_tiers_at(
            &mew_config::config_file_path(),
            provider,
            nano,
            micro,
            deci,
            authorization,
        )
        .await
    }

    pub(crate) async fn apply_router_tiers_at(
        &self,
        config_path: &std::path::Path,
        provider: String,
        nano: String,
        micro: String,
        deci: String,
        authorization: Option<crate::RemoteAuthorization>,
    ) -> Result<mew_protocol::RouterInfo> {
        let _guard = self.router_lock.lock().await;
        let config_path = config_path.to_path_buf();
        let next_tiers = mew_config::RouterTiers {
            nano: nano.clone(),
            micro: micro.clone(),
            deci: deci.clone(),
        };
        let write_provider = provider.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            if let Some(authorization) = authorization {
                authorization.require_control()?;
            }
            Ok(mew_config::update_router_tiers_at(
                &config_path,
                &write_provider,
                &next_tiers,
            )?)
        })
        .await??;
        // The watch is the live copy of the file, so apply the values just
        // written instead of re-reading the whole config.
        let mut next = self.router_info();
        next.provider = provider;
        for (id, model) in [("nano", nano), ("micro", micro), ("deci", deci)] {
            if let Some(tier) = next.tiers.iter_mut().find(|tier| tier.id == id) {
                tier.model = model;
            } else {
                next.tiers.push(mew_protocol::RouterTierInfo {
                    id: id.into(),
                    model,
                });
            }
        }
        self.router.send_replace(next);
        self.settings_changed.send_replace(());
        Ok(self.router_info())
    }
    async fn restore_python_session(&self, session_id: &str, agent: &mut Agent) {
        let may_use_code_mode = agent.code_mode.mode == Some(mew_config::CodeMode::Full)
            || agent
                .code_mode
                .models
                .values()
                .any(|mode| *mode == mew_config::CodeMode::Full)
            || agent.code_mode.mode.is_none();
        if !may_use_code_mode {
            return;
        }
        let cache = self
            .python_cache
            .get_or_init(|| mew_agent::PythonWorkerCache::new(agent.code_mode.max_idle_workers));
        let session = self
            .python_sessions
            .lock()
            .await
            .entry(session_id.to_owned())
            .or_insert_with(|| cache.session())
            .clone();
        agent.set_python_session(session);
    }

    pub fn new(
        builder: AgentBuilder,
        session_dir: PathBuf,
        switcher: Option<ModelSwitcher>,
        lister: Option<ModelLister>,
        project_pins: Arc<ProjectPinsStore>,
    ) -> Self {
        let (automation, automation_error) =
            match std::fs::read(session_dir.join("automation-settings.json")) {
                Ok(data) => match serde_json::from_slice::<AutomationSettings>(&data) {
                    Ok(settings) => (Some(settings), None),
                    Err(error) => (None, Some(error.to_string())),
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (None, None),
                Err(error) => (None, Some(error.to_string())),
            };
        let automation_initialized = automation.is_some() || automation_error.is_some();
        let automation = automation.unwrap_or_else(|| {
            if automation_error.is_some() {
                AutomationSettings {
                    auto_title_enabled: false,
                    auto_summary_enabled: false,
                }
            } else {
                AutomationSettings::default()
            }
        });

        Self {
            builder,
            switcher,
            lister,
            model_list_cache: Mutex::new(None),
            session_dir,
            project_pins,
            active: Mutex::new(HashMap::new()),
            idle_list_cache: Mutex::new(HashMap::new()),
            python_sessions: Mutex::new(HashMap::new()),
            python_cache: std::sync::OnceLock::new(),
            workspace_watchers: std::sync::Mutex::new(HashMap::new()),
            loading: Mutex::new(HashMap::new()),
            defaults_lock: Mutex::new(()),
            remote_devices: std::sync::OnceLock::new(),
            remote_controller: std::sync::OnceLock::new(),
            terminal_manager: Arc::new(crate::terminal::TerminalManager::new()),
            settings_changed: tokio::sync::watch::channel(()).0,
            auto_title_enabled: tokio::sync::watch::channel(automation.auto_title_enabled).0,
            auto_summary_enabled: tokio::sync::watch::channel(automation.auto_summary_enabled).0,
            automation_initialized: AtomicBool::new(automation_initialized),
            idle_summary_started: AtomicBool::new(false),
            automation_lock: Mutex::new(()),
            automation_error,
            // Seeded from `config.toml` by the caller right after construction.
            web_search: tokio::sync::watch::channel(mew_config::WebSearchConfig::default()).0,
            web_search_lock: Mutex::new(()),
            router: tokio::sync::watch::channel(mew_protocol::RouterInfo::default()).0,
            router_lock: Mutex::new(()),
            extension_events: Arc::new(std::sync::OnceLock::new()),
            extension_dispatcher: Arc::new(std::sync::OnceLock::new()),
            extension_cleanup: Arc::new(std::sync::Mutex::new(Vec::new())),
            #[cfg(test)]
            settings_operation_started: tokio::sync::Notify::new(),
            #[cfg(test)]
            revocation_commit_hook: std::sync::Mutex::new(None),
        }
    }

    /// Create a brand-new session.
    pub async fn create(&self, cwd: Option<PathBuf>) -> Result<Arc<Session>> {
        self.create_with_mode(cwd, false).await
    }

    pub fn emit_extension_event(
        &self,
        event_type: &str,
        session_id: Option<&str>,
        payload: serde_json::Value,
    ) {
        if let Some(cb) = self.extension_events.get() {
            cb(
                event_type.to_string(),
                session_id.map(str::to_owned),
                payload,
            );
        }
    }

    pub async fn create_with_mode(
        &self,
        cwd: Option<PathBuf>,
        scratch: bool,
    ) -> Result<Arc<Session>> {
        self.create_with_policy(cwd, scratch, None).await
    }

    pub async fn create_with_policy(
        &self,
        cwd: Option<PathBuf>,
        scratch: bool,
        policy_override: Option<mew_session::SessionPolicy>,
    ) -> Result<Arc<Session>> {
        let policy = match policy_override {
            Some(p) => Some(p),
            None => self.read_session_defaults().await?,
        };
        let session_id = format!("sess_{}", ulid::Ulid::new());
        let lease = mew_session::try_writer_lease(&self.session_dir, &session_id)
            .await
            .context("acquire session writer")?
            .context("session is open in another daemon")?;
        let mut meta = mew_session::Meta::new(&session_id);
        let agent_cwd = if scratch {
            let dir = mew_session::scratch_workspace_dir(&self.session_dir, &session_id);
            tokio::fs::create_dir_all(&dir)
                .await
                .context("create scratch workspace")?;
            meta.scratch = true;
            meta.cwd = None;
            Some(dir)
        } else {
            meta.cwd = cwd.as_ref().map(|path| path.to_string_lossy().into_owned());
            cwd
        };
        let writer = mew_session::Writer::open_at_with_meta(&self.session_dir, &session_id, meta)
            .await
            .context("open session writer")?;
        let (mut agent, model, provider) = (self.builder)(AgentBuildParams {
            session_id: session_id.clone(),
            writer,
            cwd: agent_cwd,
            scratch,
            policy,
            web_search: self.web_search.borrow().clone(),
            router: self.router.borrow().clone(),
        })?;
        self.restore_python_session(&session_id, &mut agent).await;
        load_todos(&agent).await?;
        let mut session = Session::new(
            session_id.clone(),
            agent,
            model.clone(),
            provider.clone(),
            self.session_dir.clone(),
        );
        session.scratch = scratch;
        session.writer_lease = Some(lease);
        let session = Arc::new(session);
        session
            .save_policy(&session.policy(&*session.agent.lock().await).await)
            .await?;
        self.active
            .lock()
            .await
            .insert(session_id.clone(), session.clone());
        self.emit_extension_event(
            "session.created",
            Some(&session_id),
            serde_json::json!({
                "session_id": session_id,
                "model": model,
                "provider": provider,
            }),
        );
        Ok(session)
    }

    pub(crate) async fn update_metadata(
        &self,
        session_id: &str,
        change: impl FnOnce(&mut mew_session::Meta) + Send + 'static,
    ) -> Result<mew_session::Meta> {
        anyhow::ensure!(
            std::path::Path::new(session_id)
                .file_name()
                .is_some_and(|name| name == session_id),
            "invalid session id"
        );
        let updated = mew_session::Meta::update(&self.session_dir, session_id, change)
            .await?
            .context("session not found")?;
        self.idle_list_cache.lock().await.remove(session_id);
        Ok(updated)
    }

    /// Persisted defaults apply only when creating a chat, never when resuming one.
    pub async fn read_session_defaults(&self) -> Result<Option<mew_session::SessionPolicy>> {
        let _guard = self.defaults_lock.lock().await;
        match tokio::fs::read(self.session_dir.join("new-chat-defaults.json")).await {
            Ok(bytes) => Ok(Some(
                serde_json::from_slice(&bytes).context("decode new-chat defaults")?,
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("read new-chat defaults"),
        }
    }

    pub async fn set_session_defaults(
        &self,
        policy: Option<mew_session::SessionPolicy>,
    ) -> Result<()> {
        self.set_session_defaults_authorized(policy, None).await
    }

    pub(crate) async fn set_session_defaults_authorized(
        &self,
        policy: Option<mew_session::SessionPolicy>,
        authorization: Option<crate::RemoteAuthorization>,
    ) -> Result<()> {
        let _guard = self.defaults_lock.lock().await;
        let path = self.session_dir.join("new-chat-defaults.json");
        let settings_changed = self.settings_changed.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let _file_lock = crate::remote::acquire_file_lock(&path)?;
            if let Some(authorization) = authorization {
                authorization.require_control()?;
            }
            if let Some(policy) = policy {
                anyhow::ensure!(
                    mew_hooks::PermissionMode::from_id(&policy.permission_mode).is_some(),
                    "invalid default permission mode"
                );
                let temporary = path.with_extension("json.tmp");
                std::fs::write(&temporary, serde_json::to_vec_pretty(&policy)?)?;
                std::fs::rename(temporary, path)?;
            } else {
                match std::fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            settings_changed.send_replace(());
            Ok(())
        })
        .await??;
        Ok(())
    }

    /// Attach to an active session, or resume an idle session from disk.
    pub async fn attach(&self, session_id: &str) -> Result<Arc<Session>, AttachError> {
        // Fast path: already active.
        if let Some(session) = self.active.lock().await.get(session_id).cloned() {
            return Ok(session);
        }

        if !std::path::Path::new(session_id)
            .file_name()
            .is_some_and(|name| name == session_id)
        {
            return Err(AttachError::NotFound);
        }

        // Acquire a per-session load lock to prevent TOCTOU races.
        let load_lock = {
            let mut loading = self.loading.lock().await;
            loading
                .entry(session_id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _guard = load_lock.lock().await;

        // Double-check after acquiring the lock.
        if let Some(session) = self.active.lock().await.get(session_id).cloned() {
            return Ok(session);
        }

        // Avoid creating lock files for unknown session IDs. Re-read metadata
        // under the lease before building the runtime to exclude idle deletion.
        match tokio::fs::symlink_metadata(self.session_dir.join(session_id)).await {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(AttachError::NotFound),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(AttachError::NotFound);
            }
            Err(error) => return Err(AttachError::BuildAgent(error.into())),
        }
        let lease = mew_session::try_writer_lease(&self.session_dir, session_id)
            .await
            .context("acquire session writer")?
            .ok_or(AttachError::InUse)?;

        // Read meta to check depth and created_at.
        let meta = match mew_session::Meta::read(&self.session_dir, session_id).await {
            Ok(Some(m)) => m,
            Ok(None) => return Err(AttachError::NotFound),
            Err(e) => {
                tracing::warn!(session_id, error = %e, "failed to read session meta; treating as not found");
                return Err(AttachError::NotFound);
            }
        };

        if meta.depth != 0 {
            return Err(AttachError::NotTopLevel);
        }
        if meta.id != session_id {
            return Err(AttachError::NotFound);
        }

        let initial_usage = meta.usage.as_ref().map(Into::into);
        let initial_context_tokens = meta.context_tokens;
        let is_scratch = meta.scratch;
        let cwd = if meta.scratch {
            let dir = mew_session::scratch_workspace_dir(&self.session_dir, session_id);
            tokio::fs::create_dir_all(&dir)
                .await
                .context("create scratch workspace")
                .map_err(AttachError::BuildAgent)?;
            Some(dir)
        } else {
            meta.cwd.clone().map(PathBuf::from)
        };
        let policy = mew_session::read_policy(&self.session_dir, session_id)
            .await
            .context("read session policy")
            .map_err(AttachError::BuildAgent)?;
        let writer = mew_session::Writer::open_at_with_meta(&self.session_dir, session_id, meta)
            .await
            .context("open session writer for resume")
            .map_err(AttachError::BuildAgent)?;

        let (mut agent, model, provider) = (self.builder)(AgentBuildParams {
            session_id: session_id.to_string(),
            writer,
            cwd,
            scratch: is_scratch,
            policy,
            web_search: self.web_search.borrow().clone(),
            router: self.router.borrow().clone(),
        })
        .context("build agent for resume")
        .map_err(AttachError::BuildAgent)?;
        self.restore_python_session(session_id, &mut agent).await;
        load_todos(&agent).await.map_err(AttachError::BuildAgent)?;
        agent
            .restore_flagged_files()
            .await
            .context("restore flagged files")
            .map_err(AttachError::BuildAgent)?;

        // The writer has already migrated and repaired the log. Reuse the
        // same scan for model context, transcript pages, and receipt recovery.
        let path = self.session_dir.join(session_id).join("session.jsonl");
        let mut file = tokio::fs::File::open(path)
            .await
            .context("open session history")
            .map_err(AttachError::BuildAgent)?;
        let (history_index, messages, accepted_requests) = HistoryIndex::load(&mut file)
            .await
            .context("load session history")
            .map_err(AttachError::BuildAgent)?;
        agent.load_messages(messages).await;

        let mut session = Session::new(
            session_id.to_string(),
            agent,
            model.clone(),
            provider.clone(),
            self.session_dir.clone(),
        );
        session.scratch = is_scratch;
        *session.last_usage.get_mut() = initial_usage;
        *session.last_context_tokens.get_mut() = initial_context_tokens;
        session.scratch = is_scratch;
        session.writer_lease = Some(lease);
        *session.history_index.get_mut() = Arc::new(history_index);
        session
            .prompt_receipts
            .get_mut()
            .extend_accepted(accepted_requests);
        let session = Arc::new(session);
        session
            .save_policy(&session.policy(&*session.agent.lock().await).await)
            .await
            .map_err(AttachError::BuildAgent)?;
        self.active
            .lock()
            .await
            .insert(session_id.to_string(), session.clone());
        Ok(session)
    }

    /// Remove a session from active memory.
    pub async fn remove(&self, session_id: &str) {
        if let Some(session) = self.active.lock().await.remove(session_id) {
            session.browser_access.clear();
        }
        self.loading.lock().await.remove(session_id);
    }

    pub(crate) async fn delete(
        &self,
        session_id: &str,
        requesting_client: Option<&Arc<Session>>,
        requesting_browser: Option<&std::sync::Weak<Session>>,
    ) -> Result<()> {
        self.delete_with_options(session_id, requesting_client, requesting_browser, false)
            .await
            .map(|_| ())
    }

    /// Delete a session. When `allow_child` is `true`, persistent child
    /// sessions (`depth > 0`, stored under `session_dir/<id>`) may be deleted,
    /// any active turn is cancelled and given a bounded window to drain, and
    /// the child ID is pruned from its parent's `children_session_ids`.
    /// Returns `Ok(true)` if the deleted session was top-level (or already absent).
    pub(crate) async fn delete_with_options(
        &self,
        session_id: &str,
        requesting_client: Option<&Arc<Session>>,
        requesting_browser: Option<&std::sync::Weak<Session>>,
        allow_child: bool,
    ) -> Result<bool> {
        let id = session_id.strip_prefix("sess_").unwrap_or(session_id);
        anyhow::ensure!(
            ulid::Ulid::from_string(id).is_ok_and(|value| value.to_string() == id),
            "invalid session id"
        );

        let load_lock = self
            .loading
            .lock()
            .await
            .entry(session_id.to_string())
            .or_default()
            .clone();
        let _load = load_lock.lock().await;
        let dir = self.session_dir.join(session_id);
        match tokio::fs::symlink_metadata(&dir).await {
            Ok(metadata) => anyhow::ensure!(metadata.is_dir(), "session path is not a directory"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error).context("inspect session directory"),
        }
        if allow_child {
            let maybe_active = self.active.lock().await.get(session_id).cloned();
            if let Some(session) = maybe_active {
                session.cancel_turn().await;
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
                loop {
                    let in_turn = *session.is_running.lock().await
                        || session.current_turn_cancel.lock().await.is_some();
                    let has_running = session.has_running_jobs().await;
                    let clients = session.client_count().await;
                    if (!in_turn && !has_running && Arc::strong_count(&session) <= 2)
                        || clients > 0
                        || tokio::time::Instant::now() >= deadline
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
            }
        }
        let mut active = self.active.lock().await;
        let _lease = if let Some(session) = active.get(session_id) {
            let requester_is_attached =
                requesting_client.is_some_and(|owner| Arc::ptr_eq(owner, session));
            anyhow::ensure!(
                session.client_count().await <= usize::from(requester_is_attached),
                "another client is attached to this session"
            );
            let requester_owns_browser = requesting_browser
                .is_some_and(|owner| std::ptr::eq(owner.as_ptr(), Arc::as_ptr(session)));
            // Lookups and queued work hold their own references. Keep the
            // registry locked until the directory leaves its registered path.
            let owners =
                1 + usize::from(requester_is_attached) + usize::from(requester_owns_browser);
            anyhow::ensure!(
                Arc::strong_count(session) <= owners && !session.has_running_jobs().await,
                "session still has work in progress"
            );
            None
        } else {
            drop(active);
            let lease = mew_session::try_writer_lease(&self.session_dir, session_id)
                .await
                .context("acquire session writer for deletion")?
                .context("session is open in another daemon")?;
            // The local load lock prevents another local attach until the
            // directory leaves its registered path.
            active = self.active.lock().await;
            Some(lease)
        };
        let Some(meta) = mew_session::Meta::read(&self.session_dir, session_id).await? else {
            if !tokio::fs::try_exists(&dir).await? {
                return Ok(true);
            }
            return Err(anyhow::anyhow!("session metadata is missing"));
        };
        if allow_child {
            anyhow::ensure!(meta.id == session_id, "session metadata id mismatch");
        } else {
            anyhow::ensure!(
                meta.depth == 0 && meta.id == session_id,
                "not a top-level session"
            );
        }
        let is_top_level = meta.depth == 0 && meta.parent_session_id.is_none();
        let parent_id = meta.parent_session_id.clone();
        let tombstone = self
            .session_dir
            .join(format!(".deleted-{}", ulid::Ulid::new()));
        tokio::fs::rename(&dir, &tombstone)
            .await
            .context("move session directory out of the registry")?;
        if let Some(session) = active.remove(session_id) {
            session.browser_access.clear();
            session.child_observers.lock().await.clear();
        }
        drop(active);
        self.idle_list_cache.lock().await.remove(session_id);
        self.python_sessions.lock().await.remove(session_id);
        drop(_load);
        if let Some(parent_id) = parent_id {
            let cid = session_id.to_string();
            let _ = self
                .update_metadata(&parent_id, move |m| {
                    m.children_session_ids.retain(|c| c != &cid);
                })
                .await;
        }
        if let Err(error) = tokio::fs::remove_dir_all(tombstone).await {
            tracing::warn!(%session_id, %error, "could not clean up deleted session files");
        }
        self.emit_extension_event(
            "session.deleted",
            Some(session_id),
            serde_json::json!({ "session_id": session_id }),
        );
        Ok(is_top_level)
    }

    /// Unload an unused runtime, or stop reaping if it was replaced or reattached.
    /// A connection that looked up the session but has not registered yet, or a
    /// queued/running operation, owns another strong reference. Check ownership
    /// under the active-map lock so lookup and unloading cannot race.
    pub(crate) async fn unload_detached(&self, session: &Arc<Session>) -> bool {
        let mut active = self.active.lock().await;
        if !active
            .get(&session.id)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            return true;
        }
        // Background jobs outlive their parent turn. Read their state before
        // locking clients, since completion publication takes state then clients.
        let has_running_jobs = session.has_running_jobs().await;
        let clients = session.clients.lock().await;
        if !clients.is_empty() {
            return true;
        }
        // The manager and this reaper are the only expected owners of an idle
        // runtime. Other reapers hold weak references while sleeping.
        if has_running_jobs
            || Arc::strong_count(session) > 2
            || *session.is_running.lock().await
            || session.current_turn_cancel.lock().await.is_some()
        {
            return false;
        }
        active.remove(&session.id);
        drop(active);
        self.python_sessions.lock().await.remove(&session.id);
        let mut loading = self.loading.lock().await;
        if let Some(lock) = loading.get(&session.id) {
            if Arc::strong_count(lock) == 1 {
                loading.remove(&session.id);
            }
        }
        true
    }

    async fn active_session_info(
        &self,
        session: &Arc<Session>,
        meta: Option<&mew_session::Meta>,
        agent: &mew_agent::Agent,
        is_running: bool,
        workspace_roots: &[PathBuf],
        read_disk_previews: bool,
    ) -> SessionInfo {
        let id = &session.id;
        let model = session.model.lock().await.clone();
        let provider = session.provider.lock().await.clone();
        let created_at = meta.map(|m| m.created_at).unwrap_or(0);
        let last_message_at = meta
            .and_then(|m| m.last_message_at)
            .or_else(|| meta.map(|m| m.created_at));
        let (first_message, last_message) = if read_disk_previews {
            let path = self.session_dir.join(id);
            (
                first_user_message_from_disk(&path)
                    .await
                    .or_else(|| first_user_message_text(&agent.messages)),
                last_message_from_disk(&path)
                    .await
                    .or_else(|| last_message_text(&agent.messages)),
            )
        } else {
            (
                first_user_message_text(&agent.messages),
                last_message_text(&agent.messages),
            )
        };
        SessionInfo {
            session_id: id.clone(),
            state: if is_running {
                SessionState::Running
            } else {
                SessionState::Active
            },
            model,
            provider,
            created_at,
            last_message_at,
            title: meta.and_then(|m| m.custom_title.clone()),
            summary: meta.and_then(|m| m.summary.clone()),
            client_count: session.client_count().await,
            cwd: meta.and_then(|m| m.cwd.clone()),
            scratch: meta.map(|m| m.scratch).unwrap_or(false),
            workspace_path: crate::workspace::resolve_workspace_path(
                meta.and_then(|m| m.cwd.as_deref()),
                workspace_roots,
            ),
            last_turn_failed: meta.map(|m| m.last_turn_failed).unwrap_or(false),
            archived: meta.map(|m| m.archived).unwrap_or(false),
            pinned: meta.map(|m| m.pinned).unwrap_or(false),
            group_id: meta.and_then(|m| m.group_id.clone()),
            change_stats: meta.and_then(|m| m.change_stats.clone()),
            usage: meta.and_then(|m| m.usage.as_ref().map(Into::into)),
            context_tokens: meta.and_then(|m| m.context_tokens),
            pending_permissions: session.pending_permissions.lock().await.len() as u32,
            pending_questions: session.pending_questions_count().await,
            first_message,
            last_message,
        }
    }

    async fn idle_session_info(
        &self,
        id: &str,
        path: &std::path::Path,
        meta: mew_session::Meta,
        workspace_roots: &[PathBuf],
    ) -> SessionInfo {
        let policy = match mew_session::read_policy(&self.session_dir, id).await {
            Ok(policy) => policy,
            Err(error) => {
                tracing::warn!(session_id = %id, error = %error, "failed to read listed session policy");
                None
            }
        };
        SessionInfo {
            session_id: id.to_string(),
            state: SessionState::Idle,
            model: policy
                .as_ref()
                .and_then(|p| p.model.clone())
                .or_else(|| meta.model.clone()),
            provider: policy.and_then(|p| p.provider),
            created_at: meta.created_at,
            last_message_at: meta.last_message_at.or(Some(meta.created_at)),
            title: meta.custom_title,
            summary: meta.summary,
            client_count: 0,
            cwd: meta.cwd.clone(),
            scratch: meta.scratch,
            workspace_path: crate::workspace::resolve_workspace_path(
                meta.cwd.as_deref(),
                workspace_roots,
            ),
            last_turn_failed: meta.last_turn_failed,
            archived: meta.archived,
            pinned: meta.pinned,
            group_id: meta.group_id,
            change_stats: meta.change_stats,
            usage: meta.usage.as_ref().map(Into::into),
            context_tokens: meta.context_tokens,
            pending_permissions: 0,
            pending_questions: 0,
            first_message: first_user_message_from_disk(path).await,
            last_message: last_message_from_disk(path).await,
        }
    }

    /// O(1) lookup for a single active or idle session (including persistent children).
    pub(crate) async fn get_session_info(&self, session_id: &str) -> Option<SessionInfo> {
        if !std::path::Path::new(session_id)
            .file_name()
            .is_some_and(|name| name == session_id)
        {
            return None;
        }
        let workspace_roots = crate::workspace_roots();
        let active = self.active.lock().await.get(session_id).cloned();
        if let Some(session) = active {
            let is_running = *session.is_running.lock().await;
            let agent = session.agent.lock().await;
            let meta = match mew_session::Meta::read(&self.session_dir, session_id).await {
                Ok(Some(meta)) => Some(meta),
                _ => agent.session_meta().await,
            };
            return Some(
                self.active_session_info(
                    &session,
                    meta.as_ref(),
                    &agent,
                    is_running,
                    &workspace_roots,
                    true,
                )
                .await,
            );
        }
        let path = self.session_dir.join(session_id);
        let meta = mew_session::Meta::read(&self.session_dir, session_id)
            .await
            .ok()??;
        Some(
            self.idle_session_info(session_id, &path, meta, &workspace_roots)
                .await,
        )
    }

    /// List active and idle top-level sessions.
    pub async fn list(&self) -> Vec<SessionInfo> {
        self.list_inner(false).await
    }

    /// List active and idle sessions, including persistent child sessions.
    pub(crate) async fn list_including_children(&self) -> Vec<SessionInfo> {
        self.list_inner(true).await
    }

    async fn list_inner(&self, include_children: bool) -> Vec<SessionInfo> {
        let mut infos = Vec::new();
        let workspace_roots = crate::workspace_roots();
        let active: Vec<_> = self.active.lock().await.values().cloned().collect();

        // Active sessions.
        for session in active {
            let id = &session.id;
            let is_running = *session.is_running.lock().await;
            let agent = session.agent.lock().await;
            // Skip empty idle sessions, but never omit a session whose messages
            // mutex is held by an active turn or that is already marked running.
            let has_messages = match agent.messages.try_lock() {
                Ok(messages) => !messages.is_empty(),
                Err(_) => true,
            };
            if !has_messages && !is_running {
                continue;
            }
            let meta = match mew_session::Meta::read(&self.session_dir, id).await {
                Ok(Some(meta)) => Some(meta),
                _ => agent.session_meta().await,
            };
            if !include_children
                && meta
                    .as_ref()
                    .is_some_and(|m| m.depth > 0 || m.parent_session_id.is_some())
            {
                continue;
            }
            infos.push(
                self.active_session_info(
                    &session,
                    meta.as_ref(),
                    &agent,
                    is_running,
                    &workspace_roots,
                    false,
                )
                .await,
            );
        }
        // Idle sessions from disk.
        let mut seen_idle_ids = std::collections::HashSet::new();
        if let Ok(entries) = tokio::fs::read_dir(&self.session_dir).await {
            let mut entries = entries;
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let id = match path.file_name().and_then(|s| s.to_str()) {
                    Some(id) if !id.starts_with('.') => id.to_string(),
                    _ => continue,
                };
                if self.active.lock().await.contains_key(&id) {
                    continue;
                }
                seen_idle_ids.insert(id.clone());
                let stamp = IdleSessionStamp {
                    meta: file_stamp(&path.join("meta.json")).await,
                    policy: file_stamp(&path.join("policy.json")).await,
                    jsonl: file_stamp(&path.join("session.jsonl")).await,
                };
                let cached = self
                    .idle_list_cache
                    .lock()
                    .await
                    .get(&id)
                    .filter(|cached| cached.stamp == stamp)
                    .map(|cached| (cached.is_child, cached.info.clone()));
                if let Some((is_child, cached_info)) = cached {
                    if !include_children && is_child {
                        continue;
                    }
                    if let Some(mut info) = cached_info {
                        info.workspace_path = crate::workspace::resolve_workspace_path(
                            info.cwd.as_deref(),
                            &workspace_roots,
                        );
                        infos.push(info);
                    }
                    continue;
                }
                let (is_child, info) = match mew_session::Meta::read(&self.session_dir, &id).await {
                    Ok(Some(meta)) => {
                        let is_child = meta.depth > 0 || meta.parent_session_id.is_some();
                        // Empty sessions don't need a sidebar entry.
                        let jsonl_path = path.join("session.jsonl");
                        let has_messages = match tokio::fs::metadata(&jsonl_path).await {
                            Ok(m) => m.len() > 0,
                            Err(_) => false,
                        };
                        let info = if !has_messages {
                            None
                        } else {
                            Some(
                                self.idle_session_info(&id, &path, meta, &workspace_roots)
                                    .await,
                            )
                        };
                        (is_child, info)
                    }
                    _ => (false, None),
                };
                self.idle_list_cache.lock().await.insert(
                    id,
                    CachedIdleSession {
                        stamp,
                        is_child,
                        info: info.clone(),
                    },
                );
                if (!include_children && is_child) || info.is_none() {
                    continue;
                }
                if let Some(info) = info {
                    infos.push(info);
                }
            }
        }
        self.idle_list_cache
            .lock()
            .await
            .retain(|id, _| seen_idle_ids.contains(id));

        infos
    }

    /// Broadcast a title change for a session to all active sessions' clients.
    /// This ensures the session rail (which may be viewing a different session)
    /// picks up the title change in real-time.
    pub async fn broadcast_title(&self, session_id: &str, title: String) {
        self.broadcast_all(ServerMessage::SessionTitleChanged {
            session_id: session_id.to_string(),
            title,
        })
        .await;
    }

    /// Broadcast a session activity change to all clients of that session
    /// and all other active sessions (for the rail).
    pub async fn broadcast_activity(&self, session_id: &str, activity: SessionState) {
        self.broadcast_activity_outcome(session_id, activity, false)
            .await;
    }

    pub async fn broadcast_activity_outcome(
        &self,
        session_id: &str,
        activity: SessionState,
        cancelled: bool,
    ) {
        let active = self.active.lock().await;
        let msg = ServerMessage::SessionActivityChanged {
            session_id: session_id.to_string(),
            activity,
            cancelled,
        };
        for session in active.values() {
            session.broadcast(msg.clone()).await;
        }
    }

    /// Broadcast a session stats change to all clients.
    pub async fn broadcast_stats(
        &self,
        session_id: &str,
        added: u64,
        removed: u64,
        files_changed: u64,
    ) {
        let active = self.active.lock().await;
        let msg = ServerMessage::SessionStatsChanged {
            session_id: session_id.to_string(),
            added,
            removed,
            files_changed,
        };
        for session in active.values() {
            session.broadcast(msg.clone()).await;
        }
    }

    /// Broadcast a groups-changed notification to all active sessions.
    pub async fn broadcast_groups(&self, groups: Vec<mew_protocol::GroupInfo>) {
        let active = self.active.lock().await;
        let msg = ServerMessage::GroupsChanged { groups };
        for session in active.values() {
            session.broadcast(msg.clone()).await;
        }
    }

    /// Broadcast a message to ALL active sessions' clients.
    /// Used for cross-session alerts (permission needed, turn complete, etc.)
    pub async fn broadcast_all(&self, msg: ServerMessage) {
        let active = self.active.lock().await;
        for session in active.values() {
            session.broadcast(msg.clone()).await;
        }
    }

    /// Get the cwd for a session (from active agent's meta or disk).
    pub async fn session_cwd(&self, session_id: &str) -> Option<PathBuf> {
        mew_session::validate_session_id(session_id).ok()?;
        match mew_session::Meta::read(&self.session_dir, session_id).await {
            Ok(Some(meta)) if meta.scratch => Some(mew_session::scratch_workspace_dir(
                &self.session_dir,
                session_id,
            )),
            Ok(Some(meta)) => meta.cwd.map(PathBuf::from),
            _ => None,
        }
    }
}

async fn load_todos(agent: &Agent) -> Result<()> {
    if let Some(path) = &agent.todos_path {
        *agent.todos.lock().await = mew_agent::TodoList::load(path)
            .await
            .map_err(anyhow::Error::msg)
            .context("load session todos")?;
    }
    Ok(())
}

/// Extract the first user message text from an agent's message list.
/// Returns `None` if there are no user messages or the first user message
/// has no text content. Truncates to 60 chars (matching `derive_session_title`).
fn first_user_message_text(messages: &Mutex<Vec<mew_message::Message>>) -> Option<String> {
    let msgs = messages.try_lock().ok()?;
    for msg in msgs.iter() {
        if msg.role == mew_message::Role::User {
            for part in &msg.parts {
                if let mew_message::Part::Text(tp) = part {
                    if !tp.synthetic && !tp.text.trim().is_empty() {
                        return Some(truncate_message(&tp.text));
                    }
                }
            }
        }
    }
    None
}

/// Read the first user message text from a session's JSONL file on disk.
/// Only reads the first few lines to find it — efficient for large sessions.
async fn first_user_message_from_disk(session_dir: &std::path::Path) -> Option<String> {
    let jsonl_path = session_dir.join("session.jsonl");
    let mut reader = BufReader::new(tokio::fs::File::open(jsonl_path).await.ok()?);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).await.ok()? > 0 {
        if let Ok(msg) = serde_json::from_slice::<mew_message::Message>(&line) {
            if msg.role == mew_message::Role::User {
                for part in &msg.parts {
                    if let mew_message::Part::Text(tp) = part {
                        if !tp.synthetic && !tp.text.trim().is_empty() {
                            return Some(truncate_message(&tp.text));
                        }
                    }
                }
            }
        }
        line.clear();
    }
    None
}

const LAST_MESSAGE_MAX_CHARS: usize = 160;

fn extract_last_text(msg: &mew_message::Message) -> Option<String> {
    if !matches!(
        msg.role,
        mew_message::Role::User | mew_message::Role::Assistant
    ) {
        return None;
    }
    for part in msg.parts.iter().rev() {
        if let mew_message::Part::Text(tp) = part {
            if !tp.synthetic && !tp.text.trim().is_empty() {
                return Some(truncate_preview(&tp.text, LAST_MESSAGE_MAX_CHARS));
            }
        }
    }
    None
}

/// Returns the latest non-empty user or assistant text message, truncated to
/// `LAST_MESSAGE_MAX_CHARS` chars.
fn last_message_text(messages: &Mutex<Vec<mew_message::Message>>) -> Option<String> {
    let msgs = messages.try_lock().ok()?;
    msgs.iter().rev().find_map(extract_last_text)
}

/// Read the latest non-empty user or assistant text from the tail of a
/// session's JSONL file on disk.
async fn last_message_from_disk(session_dir: &std::path::Path) -> Option<String> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let jsonl_path = session_dir.join("session.jsonl");
    let mut file = tokio::fs::File::open(jsonl_path).await.ok()?;
    let mut end = file.metadata().await.ok()?.len();
    if end == 0 {
        return None;
    }

    const CHUNK_SIZE: u64 = 64 * 1024;
    let mut carry = Vec::new();
    while end > 0 {
        let start = end.saturating_sub(CHUNK_SIZE);
        let len = (end - start) as usize;
        file.seek(std::io::SeekFrom::Start(start)).await.ok()?;
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf).await.ok()?;
        if !carry.is_empty() {
            buf.extend_from_slice(&carry);
            carry.clear();
        }

        let mut parts = buf.split(|&b| b == b'\n').peekable();
        if start > 0 {
            if let Some(first) = parts.next() {
                carry.extend_from_slice(first);
            }
        }

        let lines: Vec<&[u8]> = parts.collect();
        for line in lines.into_iter().rev() {
            if line.is_empty() {
                continue;
            }
            if let Ok(msg) = serde_json::from_slice::<mew_message::Message>(line) {
                if let Some(text) = extract_last_text(&msg) {
                    return Some(text);
                }
            }
        }
        end = start;
    }
    None
}

/// Truncate to 60 chars, collapsing whitespace and stripping newlines.
fn truncate_message(text: &str) -> String {
    truncate_preview(text, 60)
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let collapsed: String = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for observer in self.job_observers.get_mut().values() {
            observer.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn python_session_is_shared_when_a_later_model_may_use_code_mode() {
        let directory = tempfile::tempdir().unwrap();
        let server = crate::DaemonServer::with_session_dir(
            Arc::new(|params| {
                Ok((
                    Agent::new(
                        Arc::new(mew_provider_fake::FakeProvider::new(Vec::new())),
                        Arc::new(mew_hooks::NopDispatcher),
                        Some(params.writer),
                        Vec::new(),
                        None,
                    ),
                    None,
                    None,
                ))
            }),
            directory.path().to_path_buf(),
        );
        let mut agent = Agent::new(
            Arc::new(mew_provider_fake::FakeProvider::new(Vec::new())),
            Arc::new(mew_hooks::NopDispatcher),
            None,
            Vec::new(),
            None,
        );
        agent.set_model_info("glm-5.3-flash", "opencode-go");
        server
            .session_manager
            .restore_python_session("session", &mut agent)
            .await;
        assert!(server.session_manager.python_cache.get().is_some());
        assert!(server
            .session_manager
            .python_sessions
            .lock()
            .await
            .contains_key("session"));
    }

    #[tokio::test]
    async fn detached_runtime_keeps_running_shell_jobs_until_they_finish() {
        for cancelled in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let server = crate::DaemonServer::with_session_dir(
                Arc::new(|params| {
                    Ok((
                        Agent::new(
                            Arc::new(mew_provider_fake::FakeProvider::new(Vec::new())),
                            Arc::new(mew_hooks::NopDispatcher),
                            Some(params.writer),
                            Vec::new(),
                            None,
                        ),
                        None,
                        None,
                    ))
                }),
                directory.path().to_path_buf(),
            );
            let session = server.session_manager.create(None).await.unwrap();
            let (job_id, cancel, job_state) = {
                let agent = session.agent.lock().await;
                let id = agent
                    .start_shell_job(
                        "while [ ! -e finish ]; do sleep 0.01; done; printf 'done\\n'",
                        directory.path(),
                    )
                    .await;
                let jobs = agent.shell_jobs.lock().await;
                let job = &jobs[&id];
                let cancel = job.cancel.clone();
                let state = job.state.clone();
                (id, cancel, state)
            };
            session
                .publish_job_update(job_id.clone(), String::new(), "running".into())
                .await;
            assert_eq!(Arc::strong_count(&session), 2);
            let current = job_state.lock().await;
            let unload = server.session_manager.unload_detached(&session);
            tokio::pin!(unload);
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(10), &mut unload)
                    .await
                    .is_err()
            );
            let clients =
                tokio::time::timeout(std::time::Duration::from_secs(1), session.clients.lock())
                    .await
                    .expect("job state must be checked before locking clients");
            drop(clients);
            drop(current);
            let unloaded = unload.await;
            if unloaded {
                cancel.cancel();
            }
            assert!(
                !unloaded,
                "reaping must retain the idle parent's running job"
            );
            let (sender, _receiver) = ClientSender::channel(CancellationToken::new());
            let (client_id, _) = session
                .attach_client(sender, mew_protocol::ClientKind::Tui)
                .await;
            let stopped = server.session_manager.unload_detached(&session).await;
            if !stopped {
                cancel.cancel();
            }
            assert!(stopped, "reattachment must stop the detached reaper");
            session.detach_client(client_id).await;

            if cancelled {
                cancel.cancel();
            } else {
                tokio::fs::write(directory.path().join("finish"), "")
                    .await
                    .unwrap();
            }
            let (state, _) = session
                .agent
                .lock()
                .await
                .shell_job_block(&job_id, 3)
                .await
                .unwrap();
            assert!(state.is_terminal());
            tokio::time::timeout(std::time::Duration::from_secs(1), async {
                while !server.session_manager.unload_detached(&session).await {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("a completed or cancelled job must release the detached runtime");
        }
    }

    #[tokio::test]
    async fn workspace_watchers_are_shared_per_root_and_cleaned_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let server = crate::request_tests::test_server(dir.path().to_path_buf());
        let first = server.session_manager.create(None).await.unwrap();
        let second = server.session_manager.create(None).await.unwrap();

        let (guard_a, spawn_a) = server
            .session_manager
            .subscribe_workspace_watch(&first, root.clone());
        let (entry_a, cancel_a) = spawn_a.expect("first subscriber starts a watcher");
        let (guard_b, spawn_b) = server
            .session_manager
            .subscribe_workspace_watch(&second, root);
        assert!(spawn_b.is_none(), "second subscriber reuses watcher");
        assert_eq!(entry_a.live_sessions().len(), 2);

        guard_a.cancel();
        assert!(!cancel_a.is_cancelled());
        assert_eq!(entry_a.live_sessions().len(), 1);

        guard_b.cancel();
        assert!(cancel_a.is_cancelled());
        assert!(server
            .session_manager
            .workspace_watchers
            .lock()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn prompt_receipts_evict_fifo_and_update_in_place() {
        let mut receipts = PromptReceipts::new();
        for i in 0..MAX_PROMPT_RECEIPTS {
            receipts.insert(
                format!("req-{i}"),
                (mew_protocol::PromptStatus::Accepted, None),
            );
        }
        assert_eq!(receipts.len(), MAX_PROMPT_RECEIPTS);

        // Updating an existing key must not grow the queue or evict older keys.
        receipts.insert(
            "req-0".to_string(),
            (
                mew_protocol::PromptStatus::Rejected,
                Some("updated".to_string()),
            ),
        );
        assert_eq!(receipts.len(), MAX_PROMPT_RECEIPTS);
        assert_eq!(
            receipts.get("req-0"),
            Some(&(
                mew_protocol::PromptStatus::Rejected,
                Some("updated".to_string()),
            ))
        );

        // Inserting a new key evicts the oldest key (req-0).
        receipts.insert(
            "req-new".to_string(),
            (mew_protocol::PromptStatus::Accepted, None),
        );
        assert_eq!(receipts.len(), MAX_PROMPT_RECEIPTS);
        assert!(receipts.get("req-0").is_none());
        assert!(receipts.get("req-1").is_some());
        assert!(receipts.get("req-new").is_some());
    }

    #[tokio::test]
    async fn idle_list_cache_populates_invalidates_and_prunes() {
        let dir = tempfile::tempdir().unwrap();
        let server = crate::request_tests::test_server(dir.path().to_path_buf());
        let session = server.session_manager.create(None).await.unwrap();
        let session_id = session.id.clone();

        // Write a non-empty transcript so the session appears in list().
        let jsonl = dir.path().join(&session_id).join("session.jsonl");
        let msg_id = ulid::Ulid::new();
        let sess_ulid =
            ulid::Ulid::from_string(session_id.strip_prefix("sess_").unwrap_or(&session_id))
                .unwrap_or_else(|_| ulid::Ulid::new());
        let msg = mew_message::Message {
            id: msg_id,
            session_id: sess_ulid,
            role: mew_message::Role::User,
            parts: vec![mew_message::Part::Text(mew_message::TextPart {
                base: mew_message::PartBase {
                    id: ulid::Ulid::new(),
                    message_id: msg_id,
                    session_id: sess_ulid,
                },
                text: "hello world".into(),
                synthetic: false,
            })],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        };
        tokio::fs::write(
            &jsonl,
            format!("{}\n", serde_json::to_string(&msg).unwrap()),
        )
        .await
        .unwrap();
        drop(session);
        server.session_manager.remove(&session_id).await;

        let first = server.session_manager.list().await;
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].title, None);
        assert!(server
            .session_manager
            .idle_list_cache
            .lock()
            .await
            .contains_key(&session_id));

        let second = server.session_manager.list().await;
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].session_id, session_id);

        server
            .session_manager
            .update_metadata(&session_id, |meta| {
                meta.custom_title = Some("Renamed Chat".to_string());
            })
            .await
            .unwrap();
        assert!(!server
            .session_manager
            .idle_list_cache
            .lock()
            .await
            .contains_key(&session_id));

        let updated = server.session_manager.list().await;
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].title.as_deref(), Some("Renamed Chat"));

        server
            .session_manager
            .delete(&session_id, None, None)
            .await
            .unwrap();
        let after_delete = server.session_manager.list().await;
        assert!(after_delete.is_empty());
        assert!(server
            .session_manager
            .idle_list_cache
            .lock()
            .await
            .is_empty());
    }

    #[tokio::test]
    async fn list_retains_active_session_when_messages_lock_is_held_or_running() {
        let tmp = tempfile::tempdir().unwrap();
        let server = crate::request_tests::test_server(tmp.path().to_path_buf());
        let session = server.session_manager.create(None).await.unwrap();
        let session_id = session.id.clone();

        // While messages mutex is held (mid-turn), list() must still include the session.
        let messages_guard = {
            let agent = session.agent.lock().await;
            agent.messages.clone().lock_owned().await
        };
        let during_lock = server.session_manager.list().await;
        assert!(
            during_lock.iter().any(|s| s.session_id == session_id),
            "session with held messages lock must not be omitted from list()"
        );
        drop(messages_guard);

        // Even with zero messages, a session marked running must appear as Running.
        *session.is_running.lock().await = true;
        let while_running = server.session_manager.list().await;
        let info = while_running
            .iter()
            .find(|s| s.session_id == session_id)
            .expect("running session must not be omitted from list()");
        assert_eq!(info.state, SessionState::Running);
    }
}
