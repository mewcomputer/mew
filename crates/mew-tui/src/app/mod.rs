use mew_agent::{AgentEvent, AskUserQuestion};
use mew_message::{Message, Part, PartId, Role, ToolState};
use mew_provider::ProviderEvent;
use ratatui::layout::Rect;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub(crate) use activity::RenderedActivity;
pub use activity::{ActivityTarget, ActivityView, SidebarItem, SubagentTranscript};
pub(crate) use input::visual_rows;
pub use mdstream;

pub const SIDEBAR_MIN_WIDTH: u16 = 80;
pub const SIDEBAR_WIDTH: u16 = 32;
pub const PICKER_VISIBLE_ITEMS: usize = 8;
const SPINNER_TICK_DIVISOR: u8 = 5;

/// A single slash command definition.
#[derive(Debug, Clone)]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
}

/// Result of handling a slash command.
#[derive(Debug, strum::EnumIter)]
pub enum SlashResult {
    Continue,
    Quit,
    Clear,
    Message(String),
    SwitchModel(String),
    SwitchPersona(String),
    PersonaSwitchConfirm(String),
    OpenModelPicker,
    ResumeSession(String),
    ToggleMouseCapture,
    Compact,
    Todo,
    OpenSubagents,
    OpenJobs,
    OpenTools,
    OpenReview,
    Rewind(usize),
    PluginCommand {
        name: String,
        args: String,
    },
    PermissionModeMenu,
    SetPermissionMode(mew_hooks::PermissionMode),
    SetThinkingVariant(String),
    SetTheme(String),
    OpenThinkingVariantPicker,
    OpenCommandPalette,
    OpenThemePicker,
    OpenPersonaPicker,
    OpenRewindPicker,
    OpenSessionPickerFromDisk,
    /// Open the daemon session picker (daemon mode; rows attach on select).
    OpenSessionPicker,
    /// `/autotitle on|off` (daemon mode).
    SetAutoTitle(bool),
    /// `/autosummary on|off` (daemon mode).
    SetAutoSummary(bool),
    /// `/unflag <path>` — remove a file from the session's flagged-files set.
    UnflagFile(String),
    /// `/project` — request the daemon's project list and open the picker.
    OpenProjectPicker,
    /// `/rename <title>` — set a custom title on the active session
    /// (daemon mode).
    RenameSession(String),
    OpenHelp,
    /// Set, pause, resume, clear, or complete a goal.
    GoalCommand(GGoalCommand),
}

/// Goal management commands from `/goal`.
#[derive(Debug, Clone, Default)]
pub enum GGoalCommand {
    /// `/goal <text>` — set a goal directly (no approval needed).
    Set(String),
    /// `/goal` — show status.
    #[default]
    Status,
    /// `/goal pause`
    Pause,
    /// `/goal resume`
    Resume,
    /// `/goal clear`
    Clear,
    /// `/goal complete`
    Complete,
}

pub struct App {
    pub theme: crate::theme::Theme,
    pub(crate) messages: Vec<Message>,
    pub input: String,
    pub cursor: usize,
    pub scroll: u16,
    pub auto_scroll: bool,
    pub mode: Mode,
    pub help_scroll: u16,
    pub help_max_scroll: u16,
    pub help_page_rows: u16,
    pub status: Status,
    pub permission: Option<PermissionState>,
    pub user_question: Option<UserQuestionState>,
    pub goal_proposal: Option<GoalProposalState>,
    /// Identity of the daemon request currently shown in the input overlay.
    pub daemon_request_id: Option<String>,
    daemon_required_actions: VecDeque<(String, AgentEvent)>,
    /// The user's active goal (sidebar chip + status), mirroring the
    /// daemon's authoritative state.
    pub active_goal: Option<GoalView>,
    /// A pending `/goal <text>` being edited before confirmation.
    pub goal_compose: Option<GoalComposeState>,
    pub todo_editor: Option<todos::TodoEditor>,
    pub persona_switch_confirm: Option<PersonaSwitchConfirmState>,
    pub todos: Vec<mew_agent::Todo>,
    pub tool_states: HashMap<PartId, ToolDisplayState>,
    pub history: Vec<String>,
    pub history_index: Option<usize>,
    pub history_draft: Option<String>,
    /// A full turn is in flight, including hidden reasoning and tool execution.
    pub streaming: bool,
    pub spinner_frame: usize,
    spinner_sub_tick: u8,
    pub should_quit: bool,
    pub context_files: Vec<String>,
    pub tools: Vec<String>,
    pub personas: Vec<(String, String)>,
    pub active_persona: Option<String>,
    pub active_persona_color: Option<String>,
    pub permission_mode: mew_hooks::PermissionMode,
    pub mcp_status: Vec<(String, bool, usize)>,
    /// Loaded skills for autocomplete and inline skill-reference resolution.
    /// Populated at startup from standard skill locations via `mew_skills::Loader`.
    pub skill_catalog: Vec<mew_skills::Skill>,
    /// Loaded subagent definitions for autocomplete and inline reference
    /// resolution. Populated at startup from standard agent locations.
    pub subagent_catalog: Vec<mew_subagents::SubagentDef>,
    pub sidebar_collapsed: std::collections::HashMap<String, bool>,
    pub sidebar_header_rows: Vec<(u16, String)>,
    pub sidebar_item_rows: Vec<(u16, SidebarItem)>,
    pub activity_view: Option<ActivityView>,
    pub sidebar_rect: Rect,
    pub sidebar_scroll: u16,
    pub sidebar_max_scroll: u16,
    pub models: Vec<(String, String)>,
    pub thinking_variants: HashMap<String, Vec<String>>,
    /// Models whose thinking cannot be disabled (keyed by `"provider/model"` or
    /// bare model id). The picker omits `"Off"` and `/thinking off` is rejected.
    pub thinking_always_on: HashSet<String>,
    /// Numeric thinking-budget ranges keyed by bare model id, for models
    /// that accept a `thinking_budget` token cap (e.g. qwen3.8-max).
    pub thinking_budget: HashMap<String, mew_protocol::ThinkingBudgetInfo>,
    pub active_thinking_variant: Option<String>,
    /// Recently used models (most recent first), capped at 6.
    /// Loaded from persisted state and updated on model switch.
    pub recent_models: Vec<String>,
    /// Messages queued while a turn is in flight. Each is sent (oldest first)
    /// when the current turn finishes. Up-Up cancels the current turn and
    /// sends the oldest as soon as cancellation finishes.
    pub queued_messages: Vec<String>,
    /// Tracks Up-Up detection for sending queued messages immediately.
    /// Holds the count and the timestamp of the first press; resets after 15s.
    pub up_press: Option<(u32, std::time::Instant)>,
    /// Set when a turn finishes and there are queued messages to send.
    /// The main loop checks this after processing agent events and, if set,
    /// submits the oldest queued message.
    pub pending_queued_send: bool,
    session_drafts: HashMap<String, drafts::ConversationDraft>,
    submissions: HashMap<String, drafts::Submission>,
    pub attaching_session: bool,
    pub picker: Option<PickerState>,
    /// Cached fff file index for fuzzy `@` file search. Built lazily on a
    /// background thread on first picker open; `None` until it is ready.
    pub file_index: Option<std::sync::Arc<std::sync::Mutex<fff_search::file_picker::FilePicker>>>,
    pub file_index_building: bool,
    pub file_search_tx: tokio::sync::mpsc::Sender<FileSearchEvent>,
    pub file_search_rx: tokio::sync::mpsc::Receiver<FileSearchEvent>,
    pub file_search_gen: u64,
    /// Debounced plain-file query awaiting an fff search.
    pub pending_file_query: Option<String>,
    pub file_query_deadline: Option<std::time::Instant>,
    /// Latest applied fff results for the active plain query: `(query, files)`.
    pub fff_file_results: Option<(String, Vec<PickerItem>)>,
    /// Base `@`-picker candidate sets, rebuilt each time the picker opens.
    pub at_file_items: Vec<PickerItem>,
    pub at_reference_items: Vec<PickerItem>,
    pub settings: Option<crate::settings::SettingsState>,
    pub slash_selected: usize,
    pub slash_scroll: usize,
    /// Last visible item count used to lay out the slash-autocomplete popup.
    /// Updated by the autocomplete renderer so `adjust_slash_scroll` can keep the
    /// selection in view.
    pub slash_visible: usize,
    /// Rendered inline list bounds for routing wheel input above the composer.
    pub autocomplete_area: Rect,
    pub bash_expanded: bool,
    pub reasoning_expanded: HashSet<PartId>,
    pub reasoning_active_id: Option<PartId>,
    pub reasoning_started_at: Option<std::time::Instant>,
    pub reasoning_elapsed: HashMap<PartId, std::time::Duration>,
    pub reasoning_header_rows: Vec<(PartId, usize)>,
    /// Visual rows of tool-batch header lines, mapping a click back to the
    /// batch's first `ToolCall` part id. Rebuilt every `draw_chat`.
    pub tool_batch_header_rows: Vec<(PartId, usize)>,
    /// Visual-row index of each rendered `Compaction` header, paired with
    /// the compaction part's id. Rebuilt every `draw_chat` so click hit-
    /// testing for expand/collapse stays accurate.
    pub compaction_header_rows: Vec<(PartId, usize)>,
    pub pending_md_rerender: Option<mew_message::MessageId>,
    pub md_state: mdstream::DocumentState,
    pub md_stream: Option<mdstream::MdStream>,
    pub md_render_cache: ratatui_mdstream::cache::RenderCache,
    pub(crate) md_highlighter_cache:
        RefCell<Option<(String, ratatui_mdstream::highlight::SyntectHighlighter)>>,
    pub(crate) python_render_cache: RefCell<HashMap<PartId, PythonRenderCacheEntry>>,
    pub rendered_md_cache:
        HashMap<mew_message::PartId, (u16, String, Rc<ratatui_mdstream::RenderedLines>)>,
    pub last_md_width: u16,
    pub max_scroll: u16,
    pub rendered_chat: Option<RenderedChat>,
    pub chat_dirty: Option<u64>,
    pub rendered_chat_width: u16,
    pub esc_cancel_pending: Option<Instant>,
    pub ctrl_c_quit_pending: Option<Instant>,
    /// True while a cancel is in flight but the turn hasn't actually ended yet.
    /// Keeps `streaming` truthy so submits during the window are queued rather
    /// than being sent into the daemon's "turn in progress" race.
    pub cancelling: bool,
    pub retry_status: Option<String>,
    pub mouse_capture: bool,
    pub pending_mouse_toggle: bool,
    pub chat_area: Rect,
    pub chat_content_area: Rect,
    pub chat_rendered_scroll: usize,
    pub chat_scrollbar: MouseScrollbar,
    pub bell_area: Rect,
    pub picker_mouse: PickerMouseView,
    pub mouse_scroll_drag: Option<(MouseScrollTarget, u16)>,
    pub input_area: Rect,
    pub sel_anchor_row: Option<usize>,
    pub sel_anchor_col: Option<usize>,
    pub sel_end_row: Option<usize>,
    pub sel_end_col: Option<usize>,
    pub chat_rows: Vec<String>,
    pub chat_copy_metadata: Vec<ratatui_mdstream::LineMetadata>,
    pub alert: Option<(String, Instant)>,
    pub toasts: Vec<(String, Instant)>,
    pub plugin_ui: std::collections::HashMap<String, String>,
    pub dynamic_slash_commands: Vec<SlashCommand>,
    pub companion_bubble_since: Option<Instant>,
    pub status_ticker_offset: usize,
    pub status_ticker_at: Option<Instant>,
    pub git_branch: Option<String>,
    pub git_branch_resolved: bool,
    pub short_cwd: String,
    pub session_cwd: Option<std::path::PathBuf>,
    pub connection: Option<mew_client_core::ConnectionStatus>,
    pub subagents: Vec<SubagentState>,
    /// How long failed activity remains visible in the sidebar (seconds).
    /// Set from `tui.sidebar_finished_ttl_secs`; completed activity hides immediately.
    pub sidebar_finished_ttl: u64,
    pub background_jobs: Vec<BackgroundJobState>,
    pub undo_history: editor::UndoHistory,
    pub kill_ring: editor::KillRing,
    pub(crate) kill_ring_mode: Mode,
    pub history_search_query: String,
    /// Cursor into `history_search_query`, shared with the editor module.
    pub history_search_cursor: usize,
    /// Undo history for the history search query.
    pub history_search_undo: editor::UndoHistory,
    pub history_search_index: Option<usize>,
    pub history_search_saved: Option<(String, usize)>,
    pub pending_paste: Option<String>,

    // ── Daemon-mode state ──────────────────────────────────────────
    // All fields below are daemon-only. In local mode (`run_tui`), they
    // stay at their Default values and are never populated. `daemon_mode`
    // is the single gate — UI surfaces check it before rendering.
    pub daemon_mode: bool,
    pub daemon_sessions: Vec<mew_protocol::SessionInfo>,
    /// Confirmed conversations kept open in this terminal window.
    pub open_sessions: Vec<String>,
    closing_conversation: Option<String>,
    /// An attach confirmation can arrive before the conversation's transcript.
    awaiting_transcript: bool,
    /// Unknown until the terminal reports focus; interaction acknowledges visible results.
    pub terminal_focused: Option<bool>,
    pub session_turn_outcomes: std::collections::BTreeMap<String, mew_client_core::TurnOutcome>,
    pub unread_completions: std::collections::BTreeSet<String>,
    pub session_titles: std::collections::HashMap<String, String>,
    pub session_summaries: std::collections::HashMap<String, String>,
    pub session_attention: std::collections::HashMap<String, (u32, u32)>,
    /// Known project directories from the daemon (populated by
    /// `ServerMessage::ProjectList`, drives the `/project` picker).
    pub projects: Vec<mew_protocol::ProjectInfo>,
    /// Session groups from the daemon (populated by `GroupList` /
    /// `GroupsChanged`), used to group the sessions rail.
    pub groups: Vec<mew_protocol::GroupInfo>,
    pub auto_title: bool,
    pub auto_summary: bool,
    /// Cumulative diff stats for the active session. Populated from
    /// `AgentEvent::FileDelta` in local mode and from `SessionList` /
    /// `SessionStatsChanged` notifications in daemon mode.
    pub change_stats: mew_session::ChangeStats,
    /// Files flagged via the `flag_important` tool (both modes).
    pub flagged_files: Vec<mew_agent::FlaggedFileInfo>,
    pub tool_batch_expanded: std::collections::HashSet<mew_message::PartId>,
    /// Test-only instrumentation: counts how many times `ensure_chat_rendered`
    /// rebuilds the chat (the `!cache_ok` branch). Used by `test_daemon_coalescing`
    /// (AC.13) to assert the 4-agent-event cap is respected.
    /// Renamed from `render_count` doc — the test that uses this field
    /// is now `test_render_cache_batches_deltas`.
    #[cfg(test)]
    pub render_count: u32,
}

pub(crate) struct PythonRenderCacheEntry {
    pub source: String,
    pub palette: Vec<ratatui::style::Color>,
    pub expanded: bool,
    pub lines: Rc<Vec<ratatui::text::Line<'static>>>,
    pub remaining: usize,
}

/// Cached result of building the chat `Text` for one transcript state.
///
/// `lines` holds every rendered line (already indented, em-dash-fixed,
/// selection applied, and pre-wrapped to ≤ chat width so each entry is
/// exactly one visual row — letting us slice the visible window without
/// ratatui's O(scroll.y) skip). `chat_rows` is the plain-text mirror used
/// by mouse selection. `max_scroll` is cached so `scroll_up`/`scroll_down`
/// can clamp without rebuilding. `dirty_gen` is the `chat_dirty` generation
/// this cache was built from, so a stale cache is detected in O(1).
#[derive(Clone)]
pub struct RenderedChat {
    pub lines: Vec<ratatui::text::Line<'static>>,
    pub chat_rows: Vec<String>,
    pub total_wrapped: u16,
    pub max_scroll: u16,
    pub dirty_gen: u64,
}

pub struct BuiltChat {
    pub lines: Vec<ratatui::text::Line<'static>>,
    pub chat_rows: Vec<String>,
    pub copy_metadata: Vec<ratatui_mdstream::LineMetadata>,
}

/// A running or completed subagent task shown in the sidebar.
#[derive(Debug, Clone)]
pub struct SubagentState {
    pub task_id: String,
    pub child_session_id: String,
    pub name: String,
    pub started_at: Instant,
    pub status: SubagentStatus,
    pub last_progress: Option<String>,
    pub display_name: Option<String>,
    /// When the run reached a terminal state. `None` while running; drives
    /// the sidebar's finished-entry retention.
    pub finished_at: Option<Instant>,
}

#[derive(Debug, Clone)]
pub enum SubagentStatus {
    Running,
    Completed,
    Failed { reason: String },
    Cancelled,
}

/// A background shell job shown in the sidebar.
#[derive(Debug, Clone)]
pub struct BackgroundJobState {
    pub job_id: String,
    pub command: String,
    pub started_at: Instant,
    pub status: BackgroundJobStatus,
    pub finished_at: Option<Instant>,
}

#[derive(Debug, Clone)]
pub enum BackgroundJobStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    PermissionPrompt,
    SlashCommand,
    CommandPalette,
    Settings,
    UserQuestion,
    PersonaSwitchConfirm,
    Help,
    HistorySearch,
    PasteConfirm,
    GoalProposal,
    GoalCompose,
    TodoEditor,
    Activity,
}

/// Project and activity metadata displayed beneath a conversation title.
#[derive(Debug, Clone)]
pub struct PickerContext {
    pub path: String,
    pub metadata: String,
}

/// A single item in the command palette.
#[derive(Debug, Clone, Default)]
pub struct PickerItem {
    pub id: String,
    pub label: String,
    pub description: String,
    pub context: Option<PickerContext>,
    /// When true, this item renders as a non-selectable section header
    /// (e.g. "Recent" in the model picker). It is skipped by selection
    /// and filtered out when the user types a filter.
    pub header: bool,
    /// For unified `@`-picker items, the reference namespace (`"model"`,
    /// `"skill"`, or `"subagent"`); `None` for files and other pickers.
    /// Lets a filter like `model:gpt` match the value after the prefix
    /// instead of requiring the prefix itself to appear in the label.
    pub namespace: Option<&'static str>,
}

/// Scrollbar geometry captured from the rendered frame, including its thumb.
#[derive(Debug, Default, Clone, Copy)]
pub struct MouseScrollbar {
    pub area: Rect,
    pub thumb: Rect,
    pub max_scroll: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseScrollTarget {
    Chat,
    Slash,
    Picker,
}

/// Only visible selectable rows are recorded; section headers remain inert.
#[derive(Debug, Default)]
pub struct PickerMouseView {
    pub list: Rect,
    pub details: Rect,
    pub details_max_scroll: usize,
    pub rows: Vec<(u16, usize)>,
    pub scrollbar: MouseScrollbar,
}

/// State for the cmdk-style command palette.
#[derive(Debug)]
pub struct PickerState {
    pub kind: String,
    pub items: Vec<PickerItem>,
    pub filter: String,
    pub selected: usize,
    pub cursor: usize,
    /// Undo history for the filter field.
    pub filter_undo: editor::UndoHistory,
    /// Logical item offset, including section headers.
    pub scroll: usize,
    /// Wrapped description offset, controlled by Page Up and Page Down.
    pub details_scroll: usize,
    /// Visible description rows, used for page-sized navigation.
    pub visible_details: usize,
    /// Visible logical items in the list area, set by the draw pass.
    pub visible_items: usize,
    pub hint: Option<String>,
    /// Numeric budget row state for the thinking-variant picker. `None` for
    /// other pickers and for models without budget metadata.
    pub budget: Option<PickerBudget>,
}

/// State for the thinking picker's numeric budget row. The row renders as a
/// track slider; the draft is the current value as digit characters,
/// committed as `budget:<n>` on Enter or mouse-up.
#[derive(Debug)]
pub struct PickerBudget {
    pub info: mew_protocol::ThinkingBudgetInfo,
    /// Current draft value as digits ("8192"). Shown in the row; committed
    /// (clamped/snapped) as `budget:<n>`.
    pub draft: String,
    /// Draft value the picker opened with. Typing a digit while the draft
    /// still equals the seed replaces it instead of appending.
    pub seed: String,
    /// Screen rect of the track, recorded during draw so mouse events can
    /// hit-test it. Cleared when the row isn't drawn (filtered out).
    pub track_rect: Option<Rect>,
    /// True while a mouse drag on the track is in progress.
    pub dragging: bool,
}

impl PickerBudget {
    /// Clamp `value` to the declared range and snap it to the nearest step.
    fn snap(&self, value: i64) -> i64 {
        let clamped = value.clamp(self.info.min, self.info.max);
        if self.info.step <= 0 {
            return clamped;
        }
        self.info.min
            + ((clamped - self.info.min + self.info.step / 2) / self.info.step) * self.info.step
    }

    /// The value the track and commits use: the draft parsed, clamped and
    /// snapped; falls back to the metadata default when unparseable.
    pub fn snapped(&self) -> i64 {
        let parsed = self.draft.parse::<i64>().unwrap_or(self.info.default);
        self.snap(parsed)
    }

    /// Nudge the draft by `delta` tokens (result clamped/snapped).
    pub fn step(&mut self, delta: i64) {
        self.draft = self.snap(self.snapped() + delta).to_string();
    }

    /// Type a digit. Replaces the seeded value on the first keystroke, then
    /// appends (capped at 9 digits to avoid overflow).
    pub fn type_digit(&mut self, digit: char) {
        if self.draft == self.seed {
            self.draft.clear();
        }
        if self.draft.len() < 9 {
            self.draft.push(digit);
        }
    }

    /// Pop the last digit; an emptied draft reseeds to the metadata default
    /// (and becomes the new seed, so the next typed digit replaces it).
    pub fn backspace(&mut self) {
        self.draft.pop();
        if self.draft.is_empty() {
            self.draft = self.info.default.to_string();
            self.seed = self.draft.clone();
        }
    }

    /// Set the draft from a mouse column within `rect`, mapped across the
    /// range and snapped to the nearest step.
    pub fn set_from_col(&mut self, col: u16, rect: Rect) {
        let width = rect.width.max(1) as f64;
        let frac = (col.saturating_sub(rect.x) as f64 / (width - 1.0)).clamp(0.0, 1.0);
        let raw = self.info.min + ((self.info.max - self.info.min) as f64 * frac).round() as i64;
        self.draft = self.snap(raw).to_string();
    }
}

impl PickerState {
    pub fn filtered(&self) -> Vec<&PickerItem> {
        // The inline `@` picker pre-computes its candidates in
        // `sync_at_picker` (files via fff/walk, references via namespace or
        // substring matching), so no second filtering pass happens here.
        if self.is_at_picker() {
            return self.items.iter().filter(|i| !i.header).collect();
        }
        if self.filter.is_empty() {
            return self.items.iter().collect();
        }
        let f = self.filter.to_lowercase();
        let home = std::env::var_os("HOME").map(|home| home.to_string_lossy().to_lowercase());
        let normalized_path = home
            .as_deref()
            .and_then(|home| std::path::Path::new(&f).strip_prefix(home).ok())
            .map(|rest| {
                if rest.as_os_str().is_empty() {
                    "~".into()
                } else {
                    format!("~/{}", rest.display())
                }
            });
        let path_filter = normalized_path.as_deref().unwrap_or(&f);
        let mut seen_models = std::collections::HashSet::new();
        self.items
            .iter()
            .filter(|i| {
                // Section headers only appear while browsing.
                if i.header {
                    return false;
                }
                let matches = i.label.to_lowercase().contains(&f)
                    || {
                        let description = i.description.to_lowercase();
                        description.contains(&f)
                            || (path_filter != f && description.contains(path_filter))
                    }
                    || i.context.as_ref().is_some_and(|context| {
                        let path = context.path.to_lowercase();
                        path.contains(&f)
                            || path.contains(path_filter)
                            || context.metadata.to_lowercase().contains(&f)
                    });
                // Recent shortcuts duplicate full-list entries only while browsing.
                matches && (self.kind != "model" || seen_models.insert(i.id.as_str()))
            })
            .collect()
    }

    pub fn selected_item(&self) -> Option<&PickerItem> {
        let filtered = self.filtered();
        filtered.get(self.selected).copied()
    }

    /// True for the inline `@`-mention picker (files, models, skills, and
    /// subagents in one list). This picker has no dedicated filter input: it
    /// derives its filter from the chat input and renders as a bare
    /// autocomplete list.
    pub fn is_at_picker(&self) -> bool {
        self.kind == "at"
    }

    /// Move selection by `delta` (positive = down, negative = up),
    /// skipping over section headers. Wraps around.
    pub fn move_selection(&mut self, delta: i32) {
        let filtered = self.filtered();
        if filtered.is_empty() {
            return;
        }
        let len = filtered.len() as i32;
        let mut new = self.selected as i32 + delta;
        // Wrap around.
        if new < 0 {
            new = len - 1;
        } else if new >= len {
            new = 0;
        }
        // Skip headers.
        let mut attempts = 0;
        while attempts < len {
            let item = &filtered[new as usize];
            if !item.header {
                break;
            }
            new += delta;
            if new < 0 {
                new = len - 1;
            } else if new >= len {
                new = 0;
            }
            attempts += 1;
        }
        self.selected = new as usize;
        self.details_scroll = 0;
    }
}

/// Events produced by background `@`-picker file work (index builds and
/// debounced fuzzy searches) and consumed by [`App::poll_file_search`].
pub enum FileSearchEvent {
    /// A lazy fff index finished building (or failed).
    IndexReady {
        generation: u64,
        result:
            Result<std::sync::Arc<std::sync::Mutex<fff_search::file_picker::FilePicker>>, String>,
    },
    /// A fuzzy file search finished. `generation` discards stale results when
    /// the user has typed again before an older search returned.
    Results {
        generation: u64,
        query: String,
        files: Vec<PickerItem>,
    },
}

#[derive(Debug, Clone)]
pub struct Status {
    pub model: String,
    pub provider: String,
    /// Tokens in the current context: the latest request's prompt size.
    /// Snapshotted (not accumulated) so it tracks growth and compaction.
    pub context_tokens: u32,
    pub context_tokens_known: bool,
    pub cost: f64,
    pub session_id: String,
    pub context_window: u32,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            model: String::new(),
            provider: String::new(),
            context_tokens: 0,
            context_tokens_known: true,
            cost: 0.0,
            session_id: String::new(),
            context_window: 0,
        }
    }
}

#[derive(Debug)]
pub struct PermissionState {
    pub tool_name: String,
    pub call_id: String,
    pub input: serde_json::Value,
    pub tx: Option<tokio::sync::oneshot::Sender<mew_hooks::PermissionDecision>>,
    pub selected: usize,
    /// Vertical scroll offset for the tool-input text when it overflows the
    /// content area.
    pub scroll: u16,
    pub view: DecisionView,
}

/// The currently rendered body viewport of a decision dialog.
#[derive(Debug, Clone, Default)]
pub struct DecisionView {
    pub max_scroll: u16,
    pub page_rows: u16,
}

/// Shared body and pinned action geometry for decision dialogs.
pub(crate) struct DecisionLayout {
    pub popup: Rect,
    pub body: Rect,
    pub actions: Rect,
    pub hint: Rect,
}

impl DecisionLayout {
    pub fn content_width(area_width: u16, width_cap: u16) -> u16 {
        let margin = if area_width > 12 { 4 } else { 0 };
        width_cap
            .min(area_width.saturating_sub(margin))
            .saturating_sub(4)
    }

    pub fn new(area: Rect, width_cap: u16, body_rows: usize, action_rows: u16) -> Self {
        let horizontal_margin = if area.width > 12 { 4 } else { 0 };
        let vertical_margin = if area.height > 8 { 2 } else { 0 };
        let width = width_cap.min(area.width.saturating_sub(horizontal_margin));
        let height = (body_rows.min(u16::MAX as usize) as u16)
            .saturating_add(action_rows + 4)
            .min(area.height.saturating_sub(vertical_margin));
        let popup = Rect::new(
            area.x + area.width.saturating_sub(width) / 2,
            area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        );
        let inner = popup.inner(ratatui::layout::Margin::new(2, 1));
        let action_height = action_rows.min(inner.height);
        let hint_height = u16::from(inner.height > action_height);
        let body_height = inner.height.saturating_sub(action_height + hint_height + 1);
        let body = Rect::new(inner.x, inner.y, inner.width, body_height);
        let actions = Rect::new(
            inner.x,
            inner.bottom().saturating_sub(action_height + hint_height),
            inner.width,
            action_height,
        );
        let hint = Rect::new(
            inner.x,
            inner.bottom().saturating_sub(hint_height),
            inner.width,
            hint_height,
        );
        Self {
            popup,
            body,
            actions,
            hint,
        }
    }

    pub fn clamp_scroll(&self, scroll: &mut u16, view: &mut DecisionView, rows: usize) {
        view.page_rows = self.body.height;
        view.max_scroll = (rows.min(u16::MAX as usize) as u16).saturating_sub(self.body.height);
        *scroll = (*scroll).min(view.max_scroll);
    }
}

impl PermissionState {
    pub(crate) fn body_lines(&self, chat_width: u16) -> Vec<String> {
        let width = DecisionLayout::content_width(chat_width, 60);
        let json = serde_json::to_string_pretty(&self.input).unwrap_or_default();
        let mut rows =
            crate::ui::chat::wrap_text_to_width(&format!("tool  {}", self.tool_name), width);
        rows.push(String::new());
        rows.extend(
            json.lines()
                .flat_map(|line| crate::ui::chat::wrap_text_to_width(line, width)),
        );
        rows
    }

    pub(crate) fn action_rows(chat_width: u16) -> u16 {
        if DecisionLayout::content_width(chat_width, 60) < 43 {
            3
        } else {
            1
        }
    }

    /// The scroll range uses the same wrapped rows and body viewport as rendering.
    pub fn max_scroll(&self, chat_width: u16, chat_height: u16) -> Option<u16> {
        let rows = self.body_lines(chat_width).len();
        let layout = DecisionLayout::new(
            Rect::new(0, 0, chat_width, chat_height),
            60,
            rows,
            Self::action_rows(chat_width),
        );
        let max = (rows.min(u16::MAX as usize) as u16).saturating_sub(layout.body.height);
        (max > 0).then_some(max)
    }
}

/// A pending persona switch awaiting user confirmation. Populated by the
/// `/persona <name>` slash command when the target differs from the active
/// persona, and consumed (applied or discarded) by the confirm modal.
#[derive(Debug, Clone)]
pub struct PersonaSwitchConfirmState {
    pub target: PersonaSummary,
    pub current: Option<PersonaSummary>,
    pub selected: usize,
    pub scroll: u16,
    pub view: DecisionView,
}

/// Display-friendly snapshot of a persona's identity + restrictions. Built
/// by the main loop when a `/persona` switch is requested, and rendered by
/// the confirm modal. Decoupled from `mew_personas::Persona` so the tui
/// crate doesn't need to depend on the full persona type.
#[derive(Debug, Clone, Default)]
pub struct PersonaSummary {
    pub name: String,
    pub description: String,
    pub model: Option<String>,
    pub tools: Option<Vec<String>>,
    pub tools_deny: Option<Vec<String>>,
    pub skills: Option<Vec<String>>,
    pub color: Option<String>,
}

/// A pending `ask_user_question` prompt. Shown as a one-question-per-page
/// inline overlay replacing the input box, with multiple-choice options
/// and an implicit "type your own" final option.
#[derive(Debug)]
pub struct UserQuestionState {
    pub subagent: Option<mew_message::SubagentQuestionSource>,
    pub call_id: String,
    pub questions: Vec<AskUserQuestion>,
    pub answers: Vec<String>,
    pub page: usize,
    pub selected: usize,
    pub freeform_text: String,
    /// Cursor into `freeform_text`, shared with the editor module.
    pub freeform_cursor: usize,
    /// Undo history for the freeform answer.
    pub freeform_undo: editor::UndoHistory,
    pub review: bool,
    pub review_selected: usize,
    pub tx: Option<tokio::sync::oneshot::Sender<Vec<String>>>,
}

/// A pending `propose_goal` approval. Shown as a centered modal with the
/// objective text and an accept/reject toggle.
#[derive(Debug)]
pub struct GoalProposalState {
    pub call_id: String,
    pub objective: String,
    /// 0 = accept, 1 = reject.
    pub selected: usize,
    pub tx: Option<tokio::sync::oneshot::Sender<mew_agent::GoalDecision>>,
    pub scroll: u16,
    pub view: DecisionView,
}

/// The user's active goal as shown in the sidebar and status bar. The
/// daemon owns the authoritative goal state; this is the TUI's last-known
/// view, updated from goal commands and proposal confirmations.
#[derive(Debug, Clone)]
pub struct GoalView {
    pub objective: String,
    pub status: mew_agent::GoalStatus,
}

/// A user-initiated goal being composed in the `/goal` modal: the
/// objective starts from the slash argument and can be edited before
/// accepting.
#[derive(Debug)]
pub struct GoalComposeState {
    /// The objective being edited.
    pub title: String,
    /// Cursor into `title`, shared with the editor module.
    pub cursor: usize,
    /// Undo history for the objective editor.
    pub undo: editor::UndoHistory,
    /// The text as typed after `/goal`, before any modal editing.
    pub original: String,
    /// The current active goal this one would replace, if any.
    pub replacing: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ToolDisplayState {
    Running,
    Completed {
        output: String,
        diff: Option<String>,
    },
    Error(String),
}

impl App {
    pub fn new() -> Self {
        let (file_search_tx, file_search_rx) = tokio::sync::mpsc::channel(16);
        Self {
            theme: crate::theme::Theme::dark(),
            messages: Vec::new(),
            input: String::new(),
            cursor: 0,
            scroll: 0,
            auto_scroll: true,
            mode: Mode::Normal,
            help_scroll: 0,
            help_max_scroll: 0,
            help_page_rows: 0,
            status: Status::default(),
            permission: None,
            user_question: None,
            goal_proposal: None,
            daemon_request_id: None,
            daemon_required_actions: VecDeque::new(),
            active_goal: None,
            goal_compose: None,
            todo_editor: None,
            persona_switch_confirm: None,
            todos: Vec::new(),
            tool_states: HashMap::new(),
            history: Vec::new(),
            history_index: None,
            history_draft: None,
            streaming: false,
            spinner_frame: 0,
            spinner_sub_tick: 0,
            should_quit: false,
            context_files: Vec::new(),
            tools: Vec::new(),
            personas: Vec::new(),
            active_persona: None,
            active_persona_color: None,
            permission_mode: Default::default(),
            mcp_status: Vec::new(),
            skill_catalog: Vec::new(),
            subagent_catalog: Vec::new(),
            sidebar_collapsed: std::collections::HashMap::new(),
            sidebar_header_rows: Vec::new(),
            sidebar_item_rows: Vec::new(),
            activity_view: None,
            sidebar_rect: Rect::default(),
            sidebar_scroll: 0,
            sidebar_max_scroll: 0,
            models: Vec::new(),
            thinking_variants: HashMap::new(),
            thinking_always_on: HashSet::new(),
            thinking_budget: HashMap::new(),
            active_thinking_variant: None,
            recent_models: Vec::new(),
            queued_messages: Vec::new(),
            up_press: None,
            pending_queued_send: false,
            session_drafts: HashMap::new(),
            submissions: HashMap::new(),
            attaching_session: false,
            picker: None,
            file_index: None,
            file_index_building: false,
            file_search_tx,
            file_search_rx,
            file_search_gen: 0,
            pending_file_query: None,
            file_query_deadline: None,
            fff_file_results: None,
            at_file_items: Vec::new(),
            at_reference_items: Vec::new(),
            settings: None,
            slash_selected: 0,
            slash_scroll: 0,
            slash_visible: 0,
            autocomplete_area: Rect::default(),
            bash_expanded: false,
            reasoning_expanded: HashSet::new(),
            reasoning_active_id: None,
            reasoning_started_at: None,
            reasoning_elapsed: HashMap::new(),
            reasoning_header_rows: Vec::new(),
            tool_batch_header_rows: Vec::new(),
            compaction_header_rows: Vec::new(),
            pending_md_rerender: None,
            md_state: mdstream::DocumentState::new(),
            md_stream: None,
            md_render_cache: ratatui_mdstream::cache::RenderCache::new(),
            md_highlighter_cache: RefCell::new(None),
            python_render_cache: RefCell::new(HashMap::new()),
            rendered_md_cache: HashMap::new(),
            last_md_width: 0,
            max_scroll: 0,
            rendered_chat: None,
            chat_dirty: None,
            rendered_chat_width: 0,
            esc_cancel_pending: None,
            ctrl_c_quit_pending: None,
            cancelling: false,
            retry_status: None,
            mouse_capture: true,
            pending_mouse_toggle: false,
            chat_area: Rect::ZERO,
            chat_content_area: Rect::ZERO,
            chat_rendered_scroll: 0,
            chat_scrollbar: MouseScrollbar::default(),
            bell_area: Rect::default(),
            picker_mouse: PickerMouseView::default(),
            mouse_scroll_drag: None,
            input_area: Rect::ZERO,
            sel_anchor_row: None,
            sel_anchor_col: None,
            sel_end_row: None,
            sel_end_col: None,
            chat_rows: Vec::new(),
            chat_copy_metadata: Vec::new(),
            alert: None,
            toasts: Vec::new(),
            plugin_ui: std::collections::HashMap::new(),
            dynamic_slash_commands: Vec::new(),
            companion_bubble_since: None,
            status_ticker_offset: 0,
            status_ticker_at: None,
            git_branch: None,
            git_branch_resolved: false,
            short_cwd: short_cwd(),
            session_cwd: None,
            connection: None,
            subagents: Vec::new(),
            sidebar_finished_ttl: 180,
            background_jobs: Vec::new(),
            undo_history: editor::UndoHistory::default(),
            kill_ring: editor::KillRing::default(),
            kill_ring_mode: Mode::Normal,
            history_search_query: String::new(),
            history_search_cursor: 0,
            history_search_undo: editor::UndoHistory::default(),
            history_search_index: None,
            history_search_saved: None,
            pending_paste: None,
            daemon_mode: false,
            daemon_sessions: Vec::new(),
            open_sessions: Vec::new(),
            closing_conversation: None,
            awaiting_transcript: false,
            terminal_focused: None,
            session_turn_outcomes: std::collections::BTreeMap::new(),
            unread_completions: std::collections::BTreeSet::new(),
            session_titles: std::collections::HashMap::new(),
            session_summaries: std::collections::HashMap::new(),
            session_attention: std::collections::HashMap::new(),
            projects: Vec::new(),
            groups: Vec::new(),
            auto_title: false,
            auto_summary: false,
            change_stats: mew_session::ChangeStats::default(),
            flagged_files: Vec::new(),
            tool_batch_expanded: std::collections::HashSet::new(),
            #[cfg(test)]
            render_count: 0,
        }
    }

    /// Process a daemon `ServerMessage` notification. Only called in daemon
    /// mode (when `daemon_mode` is true). Updates the daemon-scoped state
    /// fields; UI surfaces read those fields during `draw()`.
    pub fn apply_daemon_notification(&mut self, msg: &mew_protocol::ServerMessage) {
        use mew_protocol::ServerMessage;
        match msg {
            ServerMessage::SubagentHistory {
                session_id,
                child_session_id,
                request_id,
                messages,
                error,
            } => {
                self.apply_subagent_history(
                    session_id,
                    child_session_id,
                    request_id,
                    messages,
                    error.as_deref(),
                );
            }
            ServerMessage::TodosUpdated { todos } => {
                self.todos = todos
                    .iter()
                    .filter_map(|todo| {
                        Some(mew_agent::Todo {
                            id: todo.id,
                            content: todo.content.clone(),
                            status: mew_agent::TodoStatus::parse(&todo.status)?,
                            depends_on: todo.depends_on.clone(),
                        })
                    })
                    .collect();
            }
            ServerMessage::Error { message } => self.set_alert(message.clone()),
            ServerMessage::SessionList { sessions } => {
                // Sync the active session's cumulative change stats (gives
                // the per-file list that `SessionStatsChanged` lacks).
                if let Some(active) = sessions
                    .iter()
                    .find(|s| s.session_id == self.status.session_id)
                {
                    self.change_stats = active.change_stats.clone().unwrap_or_default();
                    // Seed the context reading on attach/resume so the bar
                    // isn't stuck at 0 until the next turn completes.
                    if let Some(ct) = active.context_tokens {
                        self.status.context_tokens = u32::try_from(ct).unwrap_or(u32::MAX);
                        self.status.context_tokens_known = true;
                    }
                }
                self.daemon_sessions = sessions.clone();
                // The daemon assembles this list from HashMap iteration and
                // readdir order; sort newest-first so the rail and picker
                // reflect recency (last_message_at, falling back to created_at).
                self.daemon_sessions.sort_by(|a, b| {
                    let at = a.last_message_at.unwrap_or(a.created_at);
                    let bt = b.last_message_at.unwrap_or(b.created_at);
                    bt.cmp(&at).then_with(|| a.session_id.cmp(&b.session_id))
                });
            }
            ServerMessage::SessionTitleChanged { session_id, title } => {
                self.session_titles
                    .insert(session_id.clone(), title.clone());
            }
            ServerMessage::SessionSummaryChanged {
                session_id,
                summary,
            } => {
                self.session_summaries
                    .insert(session_id.clone(), summary.clone());
            }
            ServerMessage::SessionAttentionChanged {
                session_id,
                pending_permissions,
                pending_questions,
            } => {
                self.session_attention.insert(
                    session_id.clone(),
                    (*pending_permissions, *pending_questions),
                );
            }
            ServerMessage::SessionActivityChanged {
                session_id,
                activity,
                ..
            } if session_id == &self.status.session_id
                && *activity == mew_protocol::SessionState::Idle =>
            {
                // Passive observers have no prompt stream to clear a pending
                // cancellation. Active streams still finish after buffered events.
                self.cancelling = false;
            }
            ServerMessage::SessionAlert {
                title,
                kind,
                detail,
                session_id,
            } if self.conversation_is_open(session_id) => {
                // Background views in this window identify their alert owner.
                let prefix = if session_id != &self.status.session_id {
                    let name = self
                        .session_titles
                        .get(session_id)
                        .cloned()
                        .unwrap_or_else(|| session_id.chars().take(8).collect::<String>());
                    format!("[{}] ", name)
                } else {
                    String::new()
                };
                let kind_label = match kind {
                    mew_protocol::AlertKind::PermissionNeeded => "⚠ ",
                    mew_protocol::AlertKind::InputNeeded => "? ",
                    mew_protocol::AlertKind::TurnComplete => "✓ ",
                    mew_protocol::AlertKind::TurnFailed => "✗ ",
                };
                let detail_str = detail
                    .as_deref()
                    .filter(|d| !d.is_empty())
                    .map(|d| format!(": {}", d))
                    .unwrap_or_default();
                self.set_alert(format!("{}{}{}{}", prefix, kind_label, title, detail_str));
            }
            ServerMessage::SessionHistory { messages, .. } => {
                // Replay: replace the current chat with the session's
                // history. This is the /resume path — the daemon sends
                // the full message list on attach.
                self.messages.clear();
                self.python_render_cache.get_mut().clear();
                self.rendered_md_cache.clear();
                self.tool_states.clear();
                self.reasoning_expanded.clear();
                self.reasoning_elapsed.clear();
                self.tool_batch_expanded.clear();
                self.clear_selection();
                self.md_stream = None;
                self.md_state = mdstream::DocumentState::new();
                self.md_render_cache.invalidate();
                for msg in messages {
                    self.messages.push(msg.clone());
                }
                self.auto_scroll = true;
                self.awaiting_transcript = false;
                self.pending_md_rerender = self.messages.last().map(|m| m.id);
                self.mark_chat_dirty();
            }
            ServerMessage::SessionHistoryPage {
                session_id,
                messages,
                replace,
                ..
            } => {
                if session_id != &self.status.session_id {
                    return;
                }
                let scroll_anchor = if !replace && !self.auto_scroll {
                    self.rendered_chat.as_ref().map(|rendered| {
                        (
                            self.rendered_chat_width,
                            rendered.total_wrapped.saturating_sub(rendered.max_scroll),
                        )
                    })
                } else {
                    None
                };
                let scroll_anchor = scroll_anchor.map(|(width, height)| {
                    // Measure only the prepend, excluding queued growth at the tail.
                    self.ensure_chat_rendered(width.saturating_sub(2), width, height);
                    (width, height, self.max_scroll)
                });
                if *replace {
                    self.messages.clear();
                    self.python_render_cache.get_mut().clear();
                    self.rendered_md_cache.clear();
                    self.tool_states.clear();
                    self.reasoning_expanded.clear();
                    self.reasoning_elapsed.clear();
                    self.tool_batch_expanded.clear();
                    self.clear_selection();
                    self.awaiting_transcript = false;
                }
                if *replace {
                    self.messages.extend(messages.iter().cloned());
                } else {
                    let mut page = messages.clone();
                    page.append(&mut self.messages);
                    self.messages = page;
                }
                self.md_stream = None;
                self.md_state = mdstream::DocumentState::new();
                self.md_render_cache.invalidate();
                self.auto_scroll |= *replace;
                self.pending_md_rerender = self.messages.last().map(|m| m.id);
                self.mark_chat_dirty();
                if let Some((width, height, previous_max_scroll)) = scroll_anchor {
                    self.ensure_chat_rendered(width.saturating_sub(2), width, height);
                    self.scroll = self
                        .scroll
                        .saturating_add(self.max_scroll.saturating_sub(previous_max_scroll));
                }
            }
            ServerMessage::ModelSwitched {
                provider, model, ..
            } => {
                self.status.provider = provider.clone();
                self.status.model = model.clone();
            }
            ServerMessage::ProjectList { projects } => {
                self.projects = projects.clone();
                self.refresh_project_picker();
            }
            ServerMessage::GroupList { groups } | ServerMessage::GroupsChanged { groups } => {
                self.groups = groups.clone();
            }
            ServerMessage::ModelList { models } => {
                // Populate the model picker in daemon mode (mirrors the
                // local-mode `discover_models` + catalog seeding).
                self.models = models
                    .iter()
                    .map(|m| {
                        (
                            m.id.clone(),
                            m.description.clone().unwrap_or_else(|| m.provider.clone()),
                        )
                    })
                    .collect();
                self.thinking_variants = models
                    .iter()
                    .filter(|m| !m.thinking_variants.is_empty())
                    .map(|m| {
                        (
                            m.id.clone(),
                            m.thinking_variants
                                .iter()
                                .map(|v| v.name.clone())
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect();
                self.thinking_always_on = models
                    .iter()
                    .filter(|m| m.thinking_always_on)
                    .map(|m| m.id.clone())
                    .collect();
                self.thinking_budget = models
                    .iter()
                    .filter_map(|m| {
                        m.thinking_budget
                            .clone()
                            .map(|budget| (m.id.clone(), budget))
                    })
                    .collect();
                // Refresh the context window for the active model if the
                // daemon knows it.
                let active_id = format!("{}/{}", self.status.provider, self.status.model);
                if let Some(m) = models.iter().find(|m| m.id == active_id) {
                    if let Some(cw) = m.context_window {
                        self.status.context_window = cw as u32;
                    }
                }
                self.refresh_model_picker();
            }
            ServerMessage::SessionReady {
                session_id,
                model,
                provider,
                permission_mode,
                ..
            } => {
                self.clear_daemon_required_actions();
                if self.status.session_id != *session_id {
                    self.switch_conversation_draft(session_id);
                    self.todos.clear();
                    self.subagents.clear();
                    self.background_jobs.clear();
                }
                self.status.session_id = session_id.clone();
                self.awaiting_transcript = true;
                self.confirm_window_conversation(session_id);
                self.attaching_session = false;
                // On attach, update the active model/provider from the
                // daemon's session state. Fields may be empty if the
                // session hasn't been used yet.
                if let Some(m) = model {
                    if !m.is_empty() {
                        self.status.model = m.clone();
                    }
                }
                if let Some(p) = provider {
                    if !p.is_empty() {
                        self.status.provider = p.clone();
                    }
                }
                if let Some(pm) = permission_mode {
                    if let Some(mode) = mew_hooks::PermissionMode::from_id(pm) {
                        self.permission_mode = mode;
                    }
                }
            }
            ServerMessage::ThinkingVariantChanged { variant, .. } => {
                self.active_thinking_variant = variant.clone();
            }
            ServerMessage::PermissionModeChanged { mode, .. } => {
                if let Some(pm) = mew_hooks::PermissionMode::from_id(mode) {
                    self.permission_mode = pm;
                }
            }
            ServerMessage::SessionMetaChanged { session_id, .. } => {
                // A session's metadata changed (pinned, archived, etc.).
                // The next SessionList will refresh the rail.
                let _ = session_id;
            }
            ServerMessage::SessionStatsChanged {
                session_id,
                added,
                removed,
                ..
            } => {
                // Live totals update for the active session. The message
                // carries no per-file paths, so the file list stays as last
                // synced from `SessionList`.
                if session_id == &self.status.session_id {
                    self.change_stats.added = *added;
                    self.change_stats.removed = *removed;
                }
            }
            ServerMessage::FlaggedFilesChanged { files, .. } => {
                self.flagged_files = files
                    .iter()
                    .map(|f| mew_agent::FlaggedFileInfo {
                        path: f.path.clone(),
                        reason: f.reason.clone(),
                    })
                    .collect();
            }
            ServerMessage::RequestResolved { request_id } => {
                self.daemon_required_actions
                    .retain(|(id, _)| id != request_id);
                if self.daemon_request_id.as_ref() == Some(request_id) {
                    self.clear_daemon_required_action();
                    self.show_next_daemon_required_action();
                }
            }
            _ => {
                // Other notifications (ClientAttached, FsChanged, etc.)
                // are not yet consumed by the TUI.
            }
        }
    }

    /// Show daemon input requests in arrival order without losing concurrent
    /// subagent permissions or resetting an answer when a request is replayed.
    pub fn handle_daemon_required_action(&mut self, request_id: String, event: AgentEvent) {
        if self.daemon_request_id.as_ref() == Some(&request_id)
            || self
                .daemon_required_actions
                .iter()
                .any(|(id, _)| id == &request_id)
        {
            return;
        }
        self.daemon_required_actions.push_back((request_id, event));
        self.show_next_daemon_required_action();
    }

    fn show_next_daemon_required_action(&mut self) {
        if self.daemon_request_id.is_none() {
            if let Some((request_id, event)) = self.daemon_required_actions.pop_front() {
                self.daemon_request_id = Some(request_id);
                self.handle_agent_event(event);
            } else if self.todo_editor.as_ref().is_some_and(|state| {
                state.session_id == self.status.session_id && state.draft.is_some()
            }) {
                self.mode = Mode::TodoEditor;
            }
        }
    }

    fn clear_daemon_required_action(&mut self) {
        if self.daemon_request_id.take().is_some() {
            self.permission = None;
            self.user_question = None;
            self.goal_proposal = None;
            self.mode = Mode::Normal;
        }
    }

    fn clear_daemon_required_actions(&mut self) {
        self.daemon_required_actions.clear();
        self.clear_daemon_required_action();
    }

    fn finish_daemon_required_action(&mut self) {
        self.daemon_request_id = None;
        self.show_next_daemon_required_action();
    }

    /// Open a session picker that reads from disk (standalone mode).
    /// Reuses kind: "session" so the existing AttachSession dispatch works.
    pub fn open_session_picker_from_disk(&mut self) {
        use std::time::UNIX_EPOCH;
        let dir = mew_session::session_dir();
        let mut items: Vec<PickerItem> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut folders: Vec<_> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .filter(|e| e.path().join("session.jsonl").exists())
                .collect();
            folders.sort_by_key(|e| {
                e.path()
                    .join("session.jsonl")
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH)
            });
            for entry in folders.iter().rev().take(20) {
                let name = entry.file_name().to_string_lossy().to_string();
                let size = entry
                    .path()
                    .join("session.jsonl")
                    .metadata()
                    .map(|m| m.len())
                    .unwrap_or(0);
                items.push(PickerItem {
                    id: name.clone(),
                    label: name,
                    description: format!("{} bytes", size),
                    ..Default::default()
                });
            }
        }
        self.mode = Mode::CommandPalette;
        self.picker = Some(PickerState {
            kind: "session".into(),
            items,
            filter: String::new(),
            selected: 0,
            cursor: 0,
            filter_undo: editor::UndoHistory::default(),
            scroll: 0,
            details_scroll: 0,
            visible_details: 0,
            visible_items: PICKER_VISIBLE_ITEMS,
            hint: None,
            budget: None,
        });
    }

    /// Show a temporary alert that auto-clears after 3 seconds. Pushes
    /// to the toast queue (bottom-right, stacks up to 3). Also sets
    /// `alert` for backward compat with the existing centered render.
    pub fn set_alert(&mut self, text: impl Into<String>) {
        let text = text.into();
        let now = Instant::now();
        self.alert = Some((text.clone(), now));
        self.toasts.push((text, now));
        // Keep at most 3 toasts.
        while self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    /// Mark companion bubble as just-updated (for auto-dismiss timer).
    pub fn touch_companion_bubble(&mut self) {
        self.companion_bubble_since = Some(Instant::now());
    }

    /// Duration the companion bubble stays visible: max(3s, text_len * 0.075s).
    pub fn companion_bubble_ttl(text: &str) -> Duration {
        let char_ttl = Duration::from_secs_f64(text.len() as f64 * 0.075);
        char_ttl.max(Duration::from_secs(3))
    }

    /// Clear expired alerts (older than 3 seconds) and expired toasts.
    pub fn clear_expired_alerts(&mut self) {
        if let Some((_, at)) = &self.alert {
            if at.elapsed() > Duration::from_secs(3) {
                self.alert = None;
            }
        }
        // Expire toasts older than 3 seconds.
        self.toasts
            .retain(|(_, at)| at.elapsed() < Duration::from_secs(3));
    }

    // -- Input undo/redo --

    // -- Ctrl+R history search --

    /// Start a reverse history search. Saves current input state.
    pub fn start_history_search(&mut self) {
        self.history_search_saved = Some((self.input.clone(), self.cursor));
        self.history_search_query.clear();
        self.history_search_cursor = 0;
        self.history_search_undo = Default::default();
        self.history_search_index = None;
        self.mode = Mode::HistorySearch;
    }

    /// Filtered history entries matching the current search query (newest first).
    pub fn history_search_matches(&self) -> Vec<String> {
        if self.history_search_query.is_empty() {
            return self.history.iter().rev().cloned().collect();
        }
        let q = self.history_search_query.to_lowercase();
        self.history
            .iter()
            .rev()
            .filter(|h| h.to_lowercase().contains(&q))
            .cloned()
            .collect()
    }

    /// The current match text, if any.
    pub fn history_search_current_match(&self) -> Option<String> {
        let matches = self.history_search_matches();
        let idx = self.history_search_index?;
        matches.get(idx).cloned()
    }

    /// Cycle to the next (older) match.
    pub fn history_search_next(&mut self) {
        let count = self.history_search_matches().len();
        if count == 0 {
            return;
        }
        let idx = match self.history_search_index {
            Some(i) if i + 1 < count => i + 1,
            _ => 0,
        };
        self.history_search_index = Some(idx);
    }

    /// Cycle to the previous (newer) match.
    pub fn history_search_prev(&mut self) {
        let count = self.history_search_matches().len();
        if count == 0 {
            return;
        }
        let idx = match self.history_search_index {
            Some(0) | None => count - 1,
            Some(i) => i - 1,
        };
        self.history_search_index = Some(idx);
    }

    /// Confirm the search: insert the current match into the input and
    /// return to Normal mode.
    pub fn history_search_confirm(&mut self) {
        if let Some(match_text) = self.history_search_current_match() {
            self.input = match_text;
            self.cursor = self.input.len();
        }
        self.history_search_query.clear();
        self.history_search_index = None;
        self.history_search_saved = None;
        self.mode = Mode::Normal;
    }

    /// Cancel the search: restore the saved input state.
    pub fn history_search_cancel(&mut self) {
        if let Some((saved_input, saved_cursor)) = self.history_search_saved.take() {
            self.input = saved_input;
            self.cursor = saved_cursor;
        }
        self.history_search_query.clear();
        self.history_search_index = None;
        self.mode = Mode::Normal;
    }

    /// Whether the UI needs a redraw on this tick. Returns false when the
    /// app is idle (not streaming, no animations, no expiring alerts, no
    /// spinner, no status marquee). Input events and agent events always
    /// trigger a draw regardless of this flag — the main loop only consults
    /// it on `Event::Tick`.
    ///
    /// The conditions here mirror what `tick()` mutates: if `tick()` would
    /// change any visible state, we need a redraw. If `tick()` is a no-op,
    /// we can skip the draw and let the terminal stay as-is.
    pub fn needs_redraw(&self) -> bool {
        // Streaming text: always redraw (the spinner advances + text
        // may have new deltas from the drain loop).
        if self.streaming {
            return true;
        }
        // Any tool running (not streaming but a tool is executing): the
        // spinner should animate. We check tool_states for any Running
        // entry.
        if self
            .tool_states
            .values()
            .any(|s| matches!(s, ToolDisplayState::Running))
        {
            return true;
        }
        // Alert or toasts visible and may expire.
        if self.alert.is_some() || !self.toasts.is_empty() {
            return true;
        }
        // Companion bubble visible (has a TTL → may expire).
        if self.companion_bubble_since.is_some() {
            return true;
        }
        // Status marquee scrolling.
        if self.status_ticker_at.is_some() {
            return true;
        }
        // Esc-cancel or Ctrl-C-quit pending hint (has a TTL).
        if self.esc_cancel_pending.is_some() || self.ctrl_c_quit_pending.is_some() {
            return true;
        }
        // Any modal/picker open (always interactive, always redraw).
        if !matches!(self.mode, Mode::Normal | Mode::Settings) {
            return true;
        }
        false
    }

    /// Return the selected text accounting for row and column ranges.
    /// `sel_anchor_col` / `sel_end_col` are display columns; convert to byte offsets.
    pub fn selected_text(&self) -> String {
        let (ar, ac, er, ec) = match (
            self.sel_anchor_row,
            self.sel_anchor_col,
            self.sel_end_row,
            self.sel_end_col,
        ) {
            (Some(ar), Some(ac), Some(er), Some(ec)) => (ar, ac, er, ec),
            _ => return String::new(),
        };
        let lo = ar.min(er);
        let hi = ar.max(er).min(self.chat_rows.len().saturating_sub(1));
        if lo >= self.chat_rows.len() {
            return String::new();
        }
        let (lo_col, hi_col) = if ar < er {
            (ac, ec)
        } else if ar > er {
            (ec, ac)
        } else {
            (ac.min(ec), ac.max(ec))
        };
        let mut result = String::new();
        let mut breaks = 0;
        for row in lo..=hi {
            let line = &self.chat_rows[row];
            let Some(metadata) = self.chat_copy_metadata.get(row) else {
                continue;
            };
            let start = if row == lo {
                byte_at_display_offset(line, lo_col).max(metadata.content.start)
            } else {
                metadata.content.start
            };
            let end = if row == hi {
                byte_at_display_offset(line, hi_col).min(metadata.content.end)
            } else {
                metadata.content.end
            };
            if !result.is_empty() && !metadata.continues_previous {
                breaks += 1;
            }
            if start >= end {
                continue;
            }
            for _ in 0..breaks {
                result.push('\n');
            }
            breaks = 0;
            result.extend(line[start..end].chars().filter(|&ch| ch != '\r'));
        }
        result
    }

    pub fn clear_selection(&mut self) {
        self.sel_anchor_row = None;
        self.sel_anchor_col = None;
        self.sel_end_row = None;
        self.sel_end_col = None;
        self.mark_chat_dirty();
    }

    /// Whether a sidebar section defaults to collapsed. Activity sections
    /// start expanded; the environment section holds static info and starts
    /// collapsed.
    pub fn sidebar_default_collapsed(section: &str) -> bool {
        matches!(section, "environment" | "companion")
    }

    /// Toggle a sidebar section's collapsed state by name ("todos",
    /// "companion", "environment"). Clicking a section header routes here.
    pub fn toggle_sidebar_section(&mut self, section: &str) {
        let collapsed = self
            .sidebar_collapsed
            .entry(section.to_string())
            .or_insert_with(|| Self::sidebar_default_collapsed(section));
        *collapsed = !*collapsed;
    }

    /// Open the persona-switch confirm modal for the given target. The caller
    /// is responsible for actually applying the switch after the user
    /// confirms (see `take_confirmed_persona_switch`).
    pub fn request_persona_switch_confirm(
        &mut self,
        target: PersonaSummary,
        current: Option<PersonaSummary>,
    ) {
        self.persona_switch_confirm = Some(PersonaSwitchConfirmState {
            target,
            current,
            selected: 0, // default focus is the confirm button
            scroll: 0,
            view: Default::default(),
        });
        self.mode = Mode::PersonaSwitchConfirm;
    }

    /// If the user confirmed a persona switch, return the target name and
    /// clear the confirm state. Returns `None` if there is no pending switch
    /// or the user picked cancel.
    pub fn take_confirmed_persona_switch(&mut self) -> Option<String> {
        let state = self.persona_switch_confirm.take()?;
        self.mode = Mode::Normal;
        if state.selected == 0 {
            Some(state.target.name)
        } else {
            None
        }
    }

    /// Move the focus between the two buttons in the confirm modal.
    pub fn persona_confirm_focus(&mut self, delta: i32) {
        if let Some(ref mut state) = self.persona_switch_confirm {
            let n = 2; // 0 = confirm, 1 = cancel
            let cur = state.selected as i32;
            let next = (cur + delta).rem_euclid(n) as usize;
            state.selected = next;
        }
    }

    /// Like `visual_to_byte_offset` but returns `None` instead of clamping
    /// to the last valid position when the target row is out of range.
    /// Used by `cursor_visual_up` / `cursor_visual_down` which need to
    /// detect edge cases.
    fn visual_to_byte_offset_opt(
        &self,
        visual_row: usize,
        visual_col: usize,
        content_width: u16,
    ) -> Option<usize> {
        self.input_visual_rows(content_width)
            .nth(visual_row)
            .map(|(start, text, _)| {
                let width = unicode_width::UnicodeWidthStr::width(text);
                let end = start + text.len();
                let continues = self
                    .input
                    .as_bytes()
                    .get(end)
                    .is_some_and(|byte| *byte != b'\n');
                let visual_col = if continues {
                    visual_col.min(width.min(content_width.max(1) as usize).saturating_sub(1))
                } else {
                    visual_col
                };
                let offset = if width > content_width.max(1) as usize && visual_col > 0 {
                    text.len()
                } else {
                    byte_at_display_offset(text, visual_col)
                };
                start + offset
            })
    }

    /// Map a (visual_row, visual_col) in the wrapped input grid to a byte
    /// offset in `self.input`. Used by mouse click handling to position the
    /// cursor at the clicked cell.
    pub fn visual_to_byte_offset(
        &self,
        visual_row: usize,
        visual_col: usize,
        content_width: u16,
    ) -> usize {
        self.visual_to_byte_offset_opt(visual_row, visual_col, content_width)
            .unwrap_or(self.input.len())
    }

    /// Scroll chat up (show older messages). Disables auto-scroll.
    pub fn scroll_up(&mut self, amount: u16) {
        if self.auto_scroll {
            // Anchor to the actual bottom before subtracting so the first
            // scroll event is immediately visible even if the render hasn't
            // updated app.scroll yet.
            self.scroll = self.max_scroll;
        }
        self.auto_scroll = false;
        self.scroll = self.scroll.saturating_sub(amount);
    }

    /// Scroll chat down (show newer messages). Re-attaches auto-scroll at bottom.
    pub fn scroll_down(&mut self, amount: u16) {
        self.scroll = self.scroll.saturating_add(amount);
        if self.scroll >= self.max_scroll {
            self.auto_scroll = true;
        }
    }

    /// Mark the cached chat render as stale so the next draw rebuilds it.
    /// Call from every mutator that changes what `draw_chat` would produce.
    /// Scroll mutators must NOT call this — they re-render from cache.
    pub fn mark_chat_dirty(&mut self) {
        self.chat_dirty = Some(self.chat_dirty.unwrap_or(0).wrapping_add(1));
    }

    /// Pop the oldest queued message (FIFO), if any.
    pub fn pop_queued_message(&mut self) -> Option<String> {
        if self.queued_messages.is_empty() {
            None
        } else {
            let msg = self.queued_messages.remove(0);
            self.mark_chat_dirty();
            Some(msg)
        }
    }

    /// Ensure `rendered_chat` is up to date for the current `chat_dirty`
    /// generation and width. Rebuilds only when stale — idle scroll frames
    /// (which don't bump `chat_dirty`) skip the rebuild and stay O(visible).
    /// `area_height` is needed to compute `max_scroll` so scroll mutators
    /// can clamp without rebuilding.
    pub fn ensure_chat_rendered(&mut self, md_width: u16, chat_width: u16, area_height: u16) {
        if md_width == 0 || chat_width == 0 {
            return;
        }
        let dirty = self.chat_dirty;
        let width_ok = self.rendered_chat_width == chat_width;
        let cache_ok = matches!(
            (&self.rendered_chat, &dirty, width_ok),
            (Some(_), Some(_), true)
        ) && self.rendered_chat.as_ref().map(|c| c.dirty_gen) == dirty;
        if !cache_ok {
            #[cfg(test)]
            {
                self.render_count += 1;
            }
            let built = crate::ui::chat::build_chat_lines(self, md_width, chat_width);
            let total_lines = built.lines.len().min(u16::MAX as usize) as u16;
            let max_scroll = total_lines.saturating_sub(area_height);
            let dirty_gen = dirty.unwrap_or(0);
            self.chat_dirty = Some(dirty_gen);
            self.max_scroll = max_scroll;
            // Publish the plain-text mirror for mouse selection + the
            // companion overlay. Only on rebuild — idle scroll frames skip
            // this clone, keeping them O(visible).
            self.chat_rows = built.chat_rows.clone();
            self.chat_copy_metadata = built.copy_metadata;
            self.rendered_chat = Some(RenderedChat {
                lines: built.lines,
                chat_rows: built.chat_rows,
                total_wrapped: total_lines,
                max_scroll,
                dirty_gen,
            });
            self.rendered_chat_width = chat_width;
            // Re-attach auto-scroll to the new bottom. While streaming we
            // always pin to the bottom; otherwise only if already anchored.
            if self.auto_scroll {
                self.scroll = max_scroll;
            }
        } else if let Some(ref mut rc) = self.rendered_chat {
            // Width and content are unchanged, but area_height may have
            // changed (resize). Recompute max_scroll cheaply.
            let max_scroll = rc.total_wrapped.saturating_sub(area_height);
            if rc.max_scroll != max_scroll {
                rc.max_scroll = max_scroll;
                self.max_scroll = max_scroll;
                if self.auto_scroll {
                    self.scroll = max_scroll;
                }
            }
        }
    }

    /// Conversation messages (read-only accessor).
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Push a message onto the display store and mark the chat dirty so the
    /// next render picks it up. All external message pushes should go through
    /// this method (or `push_synthetic_message` / `push_user`) — never
    /// `app.messages.push(...)` directly, which skips the dirty mark.
    pub fn push_message(&mut self, msg: Message) {
        self.messages.push(msg);
        self.mark_chat_dirty();
    }

    /// Construct and push a user message from display text + attachments.
    pub fn push_user(&mut self, display: String, attachments: Vec<Part>) {
        let msg_id = ulid::Ulid::new();
        let mut parts = vec![Part::Text(mew_message::TextPart {
            base: mew_message::PartBase {
                id: ulid::Ulid::new(),
                message_id: msg_id,
                session_id: ulid::Ulid::new(),
            },
            text: display,
            synthetic: false,
        })];
        parts.extend(attachments);
        self.push_message(Message {
            id: msg_id,
            session_id: ulid::Ulid::new(),
            role: Role::User,
            parts,
            time: mew_message::Time {
                created: chrono::Utc::now().timestamp_millis(),
                completed: None,
            },
            assistant: None,
        });
    }

    /// Push a guided user message. Rendered distinctly (steering the current
    /// turn, not a fresh user turn). Marked `synthetic` so the transcript
    /// doesn't treat it as a new prompt.
    pub fn push_guidance(&mut self, text: String) {
        let msg_id = ulid::Ulid::new();
        self.push_message(Message {
            id: msg_id,
            session_id: ulid::Ulid::new(),
            role: Role::User,
            parts: vec![Part::Text(mew_message::TextPart {
                base: mew_message::PartBase {
                    id: ulid::Ulid::new(),
                    message_id: msg_id,
                    session_id: ulid::Ulid::new(),
                },
                text,
                synthetic: true,
            })],
            time: mew_message::Time {
                created: chrono::Utc::now().timestamp_millis(),
                completed: None,
            },
            assistant: None,
        });
    }

    /// Push a synthetic assistant message (e.g. `/cost` output, system
    /// alerts). Marks the chat dirty so it renders on the next draw.
    pub fn push_synthetic_message(&mut self, text: String) {
        let msg_id = ulid::Ulid::new();
        self.push_message(Message {
            id: msg_id,
            session_id: ulid::Ulid::new(),
            role: Role::Assistant,
            parts: vec![Part::Text(mew_message::TextPart {
                base: mew_message::PartBase {
                    id: ulid::Ulid::new(),
                    message_id: msg_id,
                    session_id: ulid::Ulid::new(),
                },
                text,
                synthetic: true,
            })],
            time: mew_message::Time {
                created: chrono::Utc::now().timestamp_millis(),
                completed: Some(chrono::Utc::now().timestamp_millis()),
            },
            assistant: None,
        });
    }

    /// Clear the chat display and all associated render state.
    pub fn clear_messages(&mut self) {
        self.messages.clear();
        self.python_render_cache.get_mut().clear();
        self.tool_states.clear();
        self.rendered_md_cache.clear();
        self.md_stream = None;
        self.md_state = mdstream::DocumentState::new();
        self.md_render_cache.invalidate();
        self.pending_md_rerender = None;
        self.mark_chat_dirty();
    }

    /// Rewind the display to keep only the first `n` messages. Cleans up
    /// tool states and markdown cache for removed messages.
    pub fn rewind_to(&mut self, n: usize) {
        if n >= self.messages.len() {
            return;
        }
        self.messages.truncate(n);
        // Retain cache entries whose PartId belongs to a surviving message.
        let surviving: std::collections::HashSet<mew_message::PartId> = self
            .messages
            .iter()
            .flat_map(|m| m.parts.iter().map(|p| p.id()))
            .collect();
        self.rendered_md_cache
            .retain(|id, _| surviving.contains(id));
        self.python_render_cache
            .get_mut()
            .retain(|id, _| surviving.contains(id));
        self.tool_states.clear();
        self.md_stream = None;
        self.md_state = mdstream::DocumentState::new();
        self.md_render_cache.invalidate();
        self.pending_md_rerender = None;
        self.mark_chat_dirty();
    }

    /// Toggle bash output and Python call details.
    pub fn toggle_bash_expanded(&mut self) {
        self.bash_expanded = !self.bash_expanded;
        self.mark_chat_dirty();
    }

    /// Toggle reasoning/thinking block expansion.
    /// Toggles the last reasoning block in the chat. If none are visible,
    /// falls back to toggling all known reasoning blocks.
    pub fn toggle_reasoning_expanded(&mut self) {
        if let Some(&(id, _)) = self.reasoning_header_rows.last() {
            if self.reasoning_expanded.contains(&id) {
                self.reasoning_expanded.remove(&id);
            } else {
                self.reasoning_expanded.insert(id);
            }
            self.mark_chat_dirty();
        }
    }

    /// Toggle expansion of the most recently drawn tool-call batch.
    /// Covers both regular tool batches and compaction blocks (which share
    /// the same `tool_batch_expanded` set). No-op when no collapsed/expanded
    /// header is on screen.
    pub fn toggle_tool_batch_expanded(&mut self) {
        // Prefer the most recent tool batch; fall back to the most recent
        // compaction if no batch is on screen.
        let id_opt = self
            .tool_batch_header_rows
            .last()
            .or_else(|| self.compaction_header_rows.last())
            .map(|&(id, _)| id);
        if let Some(id) = id_opt {
            if self.tool_batch_expanded.contains(&id) {
                self.tool_batch_expanded.remove(&id);
            } else {
                self.tool_batch_expanded.insert(id);
            }
            self.mark_chat_dirty();
        }
    }

    /// Record the elapsed duration for the active reasoning block. When
    /// `collapse` is true, also remove it from the expanded set so the header
    /// closes; otherwise the block stays expanded (used for the final
    /// reasoning in a message or when explicitly finalizing a part).
    fn record_reasoning_elapsed(&mut self, collapse: bool) {
        if let Some(id) = self.reasoning_active_id.take() {
            if let Some(start) = self.reasoning_started_at.take() {
                self.reasoning_elapsed.insert(id, start.elapsed());
            }
            if collapse {
                self.reasoning_expanded.remove(&id);
            }
        }
    }

    /// Insert an @-mention into the input, replacing the partial `@...` token
    /// that opened the picker. The token runs from the last `@` at or before
    /// the cursor to the cursor, so the picked mention substitutes the text the
    /// user had typed so far instead of producing `@@path`.
    pub fn insert_mention(&mut self, mention: &str) {
        if let Some(at) = self.input[..self.cursor].rfind('@') {
            self.input.replace_range(at..self.cursor, mention);
            self.cursor = at + mention.len();
        } else {
            self.input.push_str(mention);
            self.cursor += mention.len();
        }
    }

    /// Insert a skill reference into the input, replacing the `@` trigger
    /// that opened the picker.
    /// Insert a model or subagent namespace reference into the input,
    /// replacing the partial `@namespace:` token the user typed.
    pub fn insert_namespace_mention(&mut self, kind: &str, value: &str) {
        self.insert_mention(&format!("@{kind}:{value} "));
    }

    /// Return the task id of the most recently started running subagent, if
    /// any. Used by the `x` key to cancel the most recent in-flight subagent.
    pub fn most_recent_running_subagent(&self) -> Option<String> {
        self.subagents
            .iter()
            .rev()
            .find(|sa| matches!(sa.status, SubagentStatus::Running))
            .map(|sa| sa.task_id.clone())
    }

    /// Expire the pending-cancel hint and pending-quit hint.
    pub fn tick(&mut self) {
        self.poll_file_search();
        if let Some(since) = self.esc_cancel_pending {
            if since.elapsed() > Duration::from_secs(2) {
                self.esc_cancel_pending = None;
                self.ctrl_c_quit_pending = None;
            }
        }
        // Reset Up-Up detection after 15 seconds.
        if let Some((_, at)) = self.up_press {
            if at.elapsed() > Duration::from_secs(15) {
                self.up_press = None;
            }
        }
        if let Some(since) = self.ctrl_c_quit_pending {
            if since.elapsed() > Duration::from_secs(1) {
                self.ctrl_c_quit_pending = None;
            }
        }
        // Advance the status-bar marquee when pills overflow the width.
        // Only tick if the marquee is active (set when overflow is detected
        // during render). When not overflowing, `status_ticker_at` stays
        // `None` and this is a no-op.
        if let Some(last) = self.status_ticker_at {
            if last.elapsed() > Duration::from_millis(150) {
                self.status_ticker_offset = self.status_ticker_offset.wrapping_add(1);
                self.status_ticker_at = Some(Instant::now());
            }
        }
        // Advance the thinking spinner only while the agent is streaming.
        // Throttle to every Nth tick so the spinner doesn't spin too fast.
        if self.streaming {
            self.spinner_sub_tick = self.spinner_sub_tick.wrapping_add(1);
            if self.spinner_sub_tick >= SPINNER_TICK_DIVISOR {
                self.spinner_sub_tick = 0;
                self.spinner_frame = self.spinner_frame.wrapping_add(1);
            }
        }
        // Expire alerts.
        self.clear_expired_alerts();
        // Expire companion bubble.
        if let Some(since) = self.companion_bubble_since {
            // The TTL depends on the bubble text length, which we don't
            // have here. Use a conservative 10s upper bound; the render
            // path re-checks with the actual TTL.
            if since.elapsed() > Duration::from_secs(10) {
                self.companion_bubble_since = None;
            }
        }
    }

    fn build_cost_report(&self) -> String {
        let mut total = 0f64;
        let mut turns: Vec<(usize, f64)> = Vec::new();
        for (i, msg) in self.messages.iter().enumerate() {
            if let Some(ref meta) = msg.assistant {
                if meta.cost > 0.0 {
                    total += meta.cost;
                    turns.push((i, meta.cost));
                }
            }
        }
        let mut report = format!("session cost: ${:.4}\n", total);
        if turns.is_empty() {
            report.push_str("no recorded costs yet");
        } else {
            report.push_str("per-turn breakdown:\n");
            for (idx, cost) in turns {
                report.push_str(&format!("  turn {}: ${:.4}\n", idx, cost));
            }
        }
        report
    }

    /// Cycle to next slash command suggestion.
    pub fn slash_next(&mut self) {
        let filtered = self.filtered_slash_commands();
        if !filtered.is_empty() {
            self.slash_selected = (self.slash_selected + 1) % filtered.len();
            self.adjust_slash_scroll();
        }
    }

    /// Cycle to previous slash command suggestion.
    pub fn slash_prev(&mut self) {
        let filtered = self.filtered_slash_commands();
        if !filtered.is_empty() {
            self.slash_selected = if self.slash_selected == 0 {
                filtered.len() - 1
            } else {
                self.slash_selected - 1
            };
            self.adjust_slash_scroll();
        }
    }

    fn adjust_slash_scroll(&mut self) {
        let filtered = self.filtered_slash_commands();
        if filtered.is_empty() {
            return;
        }
        let visible = self.slash_visible.max(1);
        if self.slash_selected < self.slash_scroll {
            self.slash_scroll = self.slash_selected;
        } else if self.slash_selected >= self.slash_scroll + visible {
            self.slash_scroll = self.slash_selected.saturating_sub(visible - 1);
        }
    }

    /// Apply the selected slash command completion.
    pub fn apply_slash_completion(&mut self) {
        let filtered = self.filtered_slash_commands();
        if let Some(cmd) = filtered.get(self.slash_selected) {
            self.input = format!("{} ", cmd.name);
            self.cursor = self.input.len();
        }
    }

    /// How long a failed sidebar entry stays visible.
    pub fn finished_ttl(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.sidebar_finished_ttl)
    }

    /// Completed todos remain in the task record, but leave the activity view.
    pub fn todo_visible(&self, t: &mew_agent::Todo) -> bool {
        t.status != mew_agent::TodoStatus::Done
    }

    pub fn background_job_visible(&self, job: &BackgroundJobState) -> bool {
        match job.status {
            BackgroundJobStatus::Running => true,
            BackgroundJobStatus::Failed => job
                .finished_at
                .is_some_and(|at| at.elapsed() <= self.finished_ttl()),
            BackgroundJobStatus::Completed | BackgroundJobStatus::Cancelled => false,
        }
    }

    /// Keep current work and recent failures in the activity view.
    pub fn prune_sidebar_state(&mut self) {
        if self.mode != Mode::Activity {
            self.activity_view = None;
        }
        let viewing = self
            .activity_view
            .as_ref()
            .filter(|view| view.session_id == self.status.session_id)
            .and_then(|view| match &view.target {
                ActivityTarget::Subagent(id) => Some(id.as_str()),
                ActivityTarget::Job(_) | ActivityTarget::Tool { .. } | ActivityTarget::Review => {
                    None
                }
            });
        let ttl = self.finished_ttl();
        self.subagents.retain(|s| {
            viewing == Some(s.task_id.as_str())
                || match s.status {
                    SubagentStatus::Running => true,
                    SubagentStatus::Failed { .. } => {
                        s.finished_at.is_some_and(|at| at.elapsed() <= ttl)
                    }
                    SubagentStatus::Completed | SubagentStatus::Cancelled => false,
                }
        });
    }

    /// Release the input queue only after the full turn has shut down.
    pub fn finish_turn(&mut self) {
        self.streaming = false;
        self.cancelling = false;
        self.esc_cancel_pending = None;
        self.ctrl_c_quit_pending = None;
        self.retry_status = None;
        self.record_reasoning_elapsed(false);
        self.pending_queued_send = !self.queued_messages.is_empty();
        self.mark_chat_dirty();
    }

    fn upsert_nested_tool_call(&mut self, call: mew_message::NestedToolCall) {
        for message in self.messages.iter_mut().rev() {
            if message.parts.iter().any(|part| {
                matches!(part, Part::ToolCall(parent) if parent.call_id == call.parent_call_id)
            }) {
                let calls = &mut message.assistant.get_or_insert_with(Default::default).nested_tool_calls;
                if let Some(existing) = calls.iter_mut().find(|existing| existing.call_id == call.call_id) {
                    *existing = call;
                } else {
                    calls.push(call);
                }
                self.mark_chat_dirty();
                break;
            }
        }
    }

    /// Process an agent event and update state.
    pub fn handle_agent_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Provider(ProviderEvent::PartStart { part }) => {
                // Auto-expand reasoning while streaming, auto-collapse when
                // the model moves on to text or a tool call.
                match &part {
                    Part::Reasoning(rp) => {
                        // If a previous reasoning block is still active, close
                        // it out before starting a new one.
                        self.record_reasoning_elapsed(false);
                        self.reasoning_started_at = Some(std::time::Instant::now());
                        self.reasoning_active_id = Some(rp.base.id);
                        self.reasoning_expanded.insert(rp.base.id);
                    }
                    Part::Text(_) | Part::ToolCall(_) => {
                        self.record_reasoning_elapsed(true);
                    }
                    _ => {}
                }
                // Append part to the last non-synthetic assistant message, or create one.
                let seed_text = match &part {
                    Part::Text(tp) if !tp.text.is_empty() => {
                        Some(tp.text.replace('\u{2014}', "— "))
                    }
                    _ => None,
                };
                if let Some(msg) = self.messages.last_mut() {
                    let is_synthetic_assistant = msg.role == Role::Assistant
                        && !msg.parts.is_empty()
                        && msg.parts.iter().all(|p| {
                            matches!(
                                p,
                                Part::Text(mew_message::TextPart {
                                    synthetic: true,
                                    ..
                                })
                            )
                        });
                    if msg.role == Role::Assistant && !is_synthetic_assistant {
                        // When a new text part starts (e.g. after tool execution in a
                        // multi-turn loop), reset the streaming state so incremental
                        // deltas are rendered for this part, not silently dropped.
                        if matches!(part, Part::Text(_)) {
                            let mut stream = mdstream::MdStream::new(mdstream::Options::default());
                            let mut state = mdstream::DocumentState::new();
                            if let Some(ref initial) = seed_text {
                                let update = stream.append(initial);
                                state.apply(update);
                            }
                            self.md_stream = Some(stream);
                            self.md_state = state;
                            self.md_render_cache.invalidate();
                        }
                        msg.parts.push(part);
                        self.mark_chat_dirty();
                        return;
                    }
                }
                // No suitable assistant message exists; create one.
                self.messages.push(Message {
                    id: ulid::Ulid::new(),
                    session_id: ulid::Ulid::new(),
                    role: Role::Assistant,
                    parts: vec![part],
                    time: mew_message::Time {
                        created: chrono::Utc::now().timestamp_millis(),
                        completed: None,
                    },
                    assistant: None,
                });
                // Start incremental markdown stream for this message.
                let mut stream = mdstream::MdStream::new(mdstream::Options::default());
                let mut state = mdstream::DocumentState::new();
                if let Some(ref initial) = seed_text {
                    let update = stream.append(initial);
                    state.apply(update);
                }
                self.md_stream = Some(stream);
                self.md_state = state;
                self.md_render_cache.invalidate();
                self.mark_chat_dirty();
            }
            AgentEvent::Provider(ProviderEvent::PartDelta { part_id, delta, .. }) => {
                let mut is_text_delta = false;
                'search: for msg in self.messages.iter_mut().rev() {
                    if msg.role == Role::Assistant {
                        for part in &mut msg.parts {
                            if part.id() == part_id {
                                append_to_part(part, &delta);
                                is_text_delta = matches!(part, Part::Text(_));
                                break 'search;
                            }
                        }
                    }
                }
                // Feed the delta into the incremental markdown stream only for
                // the text part it tracks. Reasoning deltas render separately
                // (dimmed) and must not pollute the stream — otherwise the
                // reasoning text appears twice: once as normal markdown here,
                // once via the Part::Reasoning render.
                if is_text_delta {
                    if let Some(ref mut stream) = self.md_stream {
                        // Expand em-dashes before the markdown renderer wraps the
                        // text, so the wrap width accounts for the extra cell each
                        // em-dash gains. This prevents the Paragraph safety-net from
                        // re-wrapping a line and pushing content below the chat area.
                        let expanded_delta = delta.replace('\u{2014}', "— ");
                        let update = stream.append(&expanded_delta);
                        self.md_state.apply(update);
                    }
                }
                self.mark_chat_dirty();
            }
            AgentEvent::Provider(ProviderEvent::PartEnd { part_id }) => {
                if self.reasoning_active_id == Some(part_id) {
                    self.record_reasoning_elapsed(false);
                }
                self.mark_chat_dirty();
            }
            AgentEvent::Provider(ProviderEvent::MessageEnd {
                finish,
                usage,
                cost,
            }) => {
                // Finalize the incremental markdown stream.
                if let Some(mut stream) = self.md_stream.take() {
                    let update: mdstream::Update = stream.finalize();
                    self.md_state.apply(update);
                }
                // If the message ended with a reasoning block, record its
                // elapsed time now so it displays correctly in the transcript.
                self.record_reasoning_elapsed(false);
                // Mark the last message for re-render on next frame.
                if let Some(msg) = self.messages.last() {
                    self.pending_md_rerender = Some(msg.id);
                }
                // In daemon mode, a provider response can end before tool
                // execution or goal continuation. The turn stream owns busy
                // state; MessageEnd only finalizes this response's rendering.
                if !self.daemon_mode && finish != mew_message::Finish::ToolUse {
                    self.finish_turn();
                }
                // The latest request's prompt size is the current context
                // occupancy; snapshot it so the reading tracks growth and
                // compaction. Zero usage marks a synthetic completion (slash
                // output, harness) — keep the last real reading.
                if usage.input > 0 {
                    self.status.context_tokens = usage.input;
                    self.status.context_tokens_known = true;
                }
                self.status.cost += cost;
                if let Some(msg) = self.messages.last_mut() {
                    msg.time.completed = Some(chrono::Utc::now().timestamp_millis());
                }
                self.mark_chat_dirty();
            }
            AgentEvent::Provider(ProviderEvent::RetryWait {
                attempt,
                max_attempts,
                delay_secs,
                reason,
            }) => {
                self.retry_status = Some(format!(
                    "retrying ({}/{}): {} in {}s",
                    attempt, max_attempts, reason, delay_secs
                ));
            }
            AgentEvent::Provider(ProviderEvent::Error(err)) => {
                if !self.daemon_mode {
                    self.finish_turn();
                }
                self.push_synthetic_message(format!("Provider error: {}", err.message));
            }
            AgentEvent::PermissionRequest { call, tx } => {
                self.mode = Mode::PermissionPrompt;
                self.permission = Some(PermissionState {
                    tool_name: call.tool_name,
                    call_id: call.call_id,
                    input: call.input,
                    tx: Some(tx),
                    selected: 0,
                    scroll: 0,
                    view: Default::default(),
                });
            }
            AgentEvent::AskUser {
                call_id,
                questions,
                tx,
            } => {
                let answers = vec![String::new(); questions.len()];
                self.mode = Mode::UserQuestion;
                self.user_question = Some(UserQuestionState {
                    subagent: None,
                    call_id,
                    questions,
                    answers,
                    page: 0,
                    selected: 0,
                    freeform_text: String::new(),
                    freeform_cursor: 0,
                    freeform_undo: editor::UndoHistory::default(),
                    review: false,
                    review_selected: 0,
                    tx: Some(tx),
                });
            }
            AgentEvent::SubagentAskUser {
                source,
                call_id,
                questions,
                tx,
            } => {
                self.handle_agent_event(AgentEvent::AskUser {
                    call_id,
                    questions,
                    tx,
                });
                if let Some(question) = self.user_question.as_mut() {
                    question.subagent = Some(source);
                }
            }
            AgentEvent::TodosUpdated { todos } => {
                self.todos = todos;
            }
            AgentEvent::NestedToolStart {
                parent_call_id,
                call_id,
                tool_name,
                input,
            } => {
                self.upsert_nested_tool_call(mew_message::NestedToolCall {
                    parent_call_id,
                    call_id,
                    tool_name,
                    input,
                    status: mew_message::NestedToolStatus::Running,
                    error: None,
                    output_bytes: None,
                });
            }
            AgentEvent::NestedToolEnd {
                parent_call_id,
                call_id,
                success,
                error,
                output_bytes,
            } => {
                for message in self.messages.iter_mut().rev() {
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
                        call.error = error;
                        call.output_bytes = output_bytes;
                        self.mark_chat_dirty();
                        break;
                    }
                }
            }
            AgentEvent::ToolStart { call_id } => {
                // Find the tool call part and mark as running.
                for msg in self.messages.iter_mut().rev() {
                    for part in &mut msg.parts {
                        if let Part::ToolCall(tc) = part {
                            if tc.call_id == call_id {
                                self.tool_states
                                    .insert(tc.base.id, ToolDisplayState::Running);
                                break;
                            }
                        }
                    }
                }
                self.mark_chat_dirty();
            }
            AgentEvent::ToolProgress { call_id, chunk } => {
                // Append chunk to the running tool call's output.
                for msg in self.messages.iter_mut().rev() {
                    for part in &mut msg.parts {
                        if let Part::ToolCall(tc) = part {
                            if tc.call_id == call_id {
                                if let ToolState::Running(ref mut running) = tc.state {
                                    if !running.output.is_empty() {
                                        running.output.push('\n');
                                    }
                                    running.output.push_str(&chunk);
                                }
                                break;
                            }
                        }
                    }
                }
                self.mark_chat_dirty();
            }
            AgentEvent::ToolEnd { call_id, success } => {
                for msg in self.messages.iter_mut().rev() {
                    for part in &mut msg.parts {
                        if let Part::ToolCall(tc) = part {
                            if tc.call_id == call_id {
                                // Only set a default state if PartUpdated hasn't
                                // already populated it (which carries the diff).
                                if let std::collections::hash_map::Entry::Vacant(e) =
                                    self.tool_states.entry(tc.base.id)
                                {
                                    let state = if success {
                                        ToolDisplayState::Completed {
                                            output: String::new(),
                                            diff: None,
                                        }
                                    } else {
                                        ToolDisplayState::Error(String::new())
                                    };
                                    e.insert(state);
                                }
                                break;
                            }
                        }
                    }
                }
                self.mark_chat_dirty();
            }
            AgentEvent::PartUpdated { part_id, part } => {
                if let Part::ToolCall(tc) = &part {
                    let state = match &tc.state {
                        ToolState::Running(_) => ToolDisplayState::Running,
                        ToolState::Completed(c) => ToolDisplayState::Completed {
                            output: c.output.clone(),
                            diff: c.diff.clone(),
                        },
                        ToolState::Error(e) => ToolDisplayState::Error(e.error.clone()),
                        _ => ToolDisplayState::Running,
                    };
                    self.tool_states.insert(part_id, state);
                }
                // Update the part in messages.
                for msg in self.messages.iter_mut().rev() {
                    for p in &mut msg.parts {
                        if p.id() == part_id {
                            *p = part.clone();
                            break;
                        }
                    }
                }
                self.mark_chat_dirty();
            }
            AgentEvent::Error(msg) => {
                if !self.daemon_mode {
                    self.finish_turn();
                }
                self.push_synthetic_message(format!("Error: {}", msg));
            }
            AgentEvent::SubagentStart {
                parent_call_id,
                child_session_id,
                name,
                display_name,
                ..
            } => {
                let state = SubagentState {
                    task_id: parent_call_id,
                    child_session_id,
                    name,
                    started_at: Instant::now(),
                    status: SubagentStatus::Running,
                    last_progress: None,
                    display_name,
                    finished_at: None,
                };
                if let Some(existing) = self
                    .subagents
                    .iter_mut()
                    .find(|sa| sa.task_id == state.task_id)
                {
                    *existing = state;
                } else {
                    self.subagents.push(state);
                }
            }
            AgentEvent::SubagentProgress { .. } => {}
            AgentEvent::SubagentStatus {
                parent_call_id,
                message,
                ..
            } => {
                if let Some(sa) = self
                    .subagents
                    .iter_mut()
                    .find(|s| s.task_id == parent_call_id)
                {
                    sa.last_progress = Some(message);
                }
            }
            AgentEvent::SubagentEnd {
                parent_call_id,
                child_session_id,
                outcome,
                ..
            } => {
                if let Some(sa) = self
                    .subagents
                    .iter_mut()
                    .find(|s| s.task_id == parent_call_id && s.child_session_id == child_session_id)
                {
                    sa.status = match outcome {
                        mew_agent::SubagentOutcome::Completed => SubagentStatus::Completed,
                        mew_agent::SubagentOutcome::Cancelled => SubagentStatus::Cancelled,
                        mew_agent::SubagentOutcome::Failed { reason } => {
                            SubagentStatus::Failed { reason }
                        }
                    };
                    sa.finished_at = Some(Instant::now());
                    if self.activity_view.as_ref().is_some_and(|view| view.session_id == self.status.session_id && matches!(&view.target, ActivityTarget::Subagent(id) if id == &parent_call_id)) {
                        self.refresh_activity();
                    }
                }
            }
            AgentEvent::SubagentPermissionRequest { call, tx, .. } => {
                self.permission = Some(crate::app::PermissionState {
                    tool_name: call.tool_name.clone(),
                    call_id: call.call_id.clone(),
                    input: call.input.clone(),
                    tx: Some(tx),
                    selected: 0,
                    scroll: 0,
                    view: Default::default(),
                });
                self.mode = crate::app::Mode::PermissionPrompt;
            }
            AgentEvent::WorkspacePermissionRequest { path, tx } => {
                self.permission = Some(crate::app::PermissionState {
                    tool_name: "workspace".into(),
                    call_id: String::new(),
                    input: serde_json::json!({"path": path.to_string_lossy()}),
                    tx: Some(tx),
                    selected: 0,
                    scroll: 0,
                    view: Default::default(),
                });
                self.mode = crate::app::Mode::PermissionPrompt;
            }
            AgentEvent::JobUpdate {
                job_id,
                command,
                state,
            } => {
                let status = match state.as_str() {
                    "running" => BackgroundJobStatus::Running,
                    "completed" => BackgroundJobStatus::Completed,
                    "failed" => BackgroundJobStatus::Failed,
                    // "cancelled" or any unrecognized value.
                    _ => BackgroundJobStatus::Cancelled,
                };
                if let Some(job) = self.background_jobs.iter_mut().find(|j| j.job_id == job_id) {
                    if matches!(status, BackgroundJobStatus::Running)
                        && !matches!(job.status, BackgroundJobStatus::Running)
                    {
                        job.started_at = Instant::now();
                    }
                    job.finished_at = if matches!(status, BackgroundJobStatus::Running) {
                        None
                    } else {
                        job.finished_at.or_else(|| Some(Instant::now()))
                    };
                    job.command = command;
                    job.status = status;
                } else {
                    // First update we've seen for this job.
                    self.background_jobs.push(BackgroundJobState {
                        job_id,
                        command,
                        started_at: Instant::now(),
                        finished_at: (!matches!(status, BackgroundJobStatus::Running))
                            .then(Instant::now),
                        status,
                    });
                }
            }
            AgentEvent::FileDelta {
                path,
                added,
                removed,
            } => {
                self.change_stats.apply_delta(&path, added, removed);
            }
            AgentEvent::ChildGuidanceContinuation => {}
            AgentEvent::Compacting { .. } => {}
            AgentEvent::FlaggedFilesChanged { files } => {
                self.flagged_files = files;
            }
            AgentEvent::GoalProposed {
                call_id,
                objective,
                tx,
            } => {
                self.mode = Mode::GoalProposal;
                self.goal_proposal = Some(GoalProposalState {
                    call_id,
                    objective,
                    selected: 0,
                    tx: Some(tx),
                    scroll: 0,
                    view: Default::default(),
                });
            }
        }
    }

    /// Send a permission decision.
    pub fn send_permission_decision(&mut self, decision: mew_hooks::PermissionDecision) {
        if let Some(perm) = self.permission.take() {
            if let Some(tx) = perm.tx {
                let _ = tx.send(decision);
            }
        }
        self.mode = Mode::Normal;
        self.finish_daemon_required_action();
    }

    /// Select next permission option.
    pub fn permission_next(&mut self) {
        if let Some(ref mut perm) = self.permission {
            perm.selected = (perm.selected + 1) % 3;
        }
    }

    /// Select previous permission option.
    pub fn permission_prev(&mut self) {
        if let Some(ref mut perm) = self.permission {
            perm.selected = if perm.selected == 0 {
                2
            } else {
                perm.selected - 1
            };
        }
    }

    /// Number of selectable rows on the current question page: author-supplied
    /// options + 1 implicit freeform row.
    fn user_question_row_count(uq: &UserQuestionState) -> usize {
        uq.questions
            .get(uq.page)
            .map(|q| q.options.len() + 1)
            .unwrap_or(1)
    }

    /// Move the highlight down by one row on the current page (wraps).
    pub fn user_question_select_next(&mut self) {
        if let Some(ref mut uq) = self.user_question {
            if uq.review {
                uq.review_selected = (uq.review_selected + 1) % 2;
            } else {
                let n = Self::user_question_row_count(uq);
                uq.selected = (uq.selected + 1) % n;
            }
        }
    }

    /// Move the highlight up by one row on the current page (wraps).
    pub fn user_question_select_prev(&mut self) {
        if let Some(ref mut uq) = self.user_question {
            if uq.review {
                uq.review_selected = if uq.review_selected == 0 { 1 } else { 0 };
            } else {
                let n = Self::user_question_row_count(uq);
                uq.selected = if uq.selected == 0 {
                    n - 1
                } else {
                    uq.selected - 1
                };
            }
        }
    }

    /// Move the highlight right on the review page (Submit / Cancel only).
    pub fn user_question_review_next(&mut self) {
        if let Some(ref mut uq) = self.user_question {
            if uq.review {
                uq.review_selected = (uq.review_selected + 1) % 2;
            }
        }
    }

    /// Move the highlight left on the review page.
    pub fn user_question_review_prev(&mut self) {
        if let Some(ref mut uq) = self.user_question {
            if uq.review {
                uq.review_selected = if uq.review_selected == 0 { 1 } else { 0 };
            }
        }
    }

    /// Jump directly to row N (1-indexed, for digit shortcuts).
    pub fn user_question_jump(&mut self, n: usize) {
        if let Some(ref mut uq) = self.user_question {
            let rows = Self::user_question_row_count(uq);
            if n >= 1 && n <= rows {
                uq.selected = n - 1;
            }
        }
    }

    /// Append a character to the freeform text when the freeform row is
    /// selected. No-op otherwise.
    pub fn user_question_type_char(&mut self, c: char) {
        if let Some(ref mut uq) = self.user_question {
            if !uq.review {
                let freeform_index = uq
                    .questions
                    .get(uq.page)
                    .map(|q| q.options.len())
                    .unwrap_or(0);
                if uq.selected == freeform_index {
                    editor::insert(&mut uq.freeform_text, &mut uq.freeform_cursor, c);
                }
            }
        }
    }

    /// Delete the last character from the freeform text when the freeform row
    /// is selected. No-op otherwise.
    pub fn user_question_backspace(&mut self) {
        if let Some(ref mut uq) = self.user_question {
            if !uq.review {
                let freeform_index = uq
                    .questions
                    .get(uq.page)
                    .map(|q| q.options.len())
                    .unwrap_or(0);
                if uq.selected == freeform_index {
                    editor::backspace(&mut uq.freeform_text, &mut uq.freeform_cursor);
                }
            }
        }
    }

    /// Commit the current selection. On the question page this saves the
    /// answer and advances (or goes to review for multi-question calls). On
    /// the review page this activates the highlighted action.
    pub fn user_question_confirm(&mut self) {
        enum Next {
            Advance,
            Submit,
            Cancel,
        }
        let next = if let Some(ref mut uq) = self.user_question {
            if uq.review {
                match uq.review_selected {
                    0 => Next::Submit,
                    _ => Next::Cancel,
                }
            } else {
                let question = match uq.questions.get(uq.page) {
                    Some(q) => q,
                    None => return,
                };
                let answer = if uq.selected < question.options.len() {
                    question.options[uq.selected].label.clone()
                } else if !uq.freeform_text.is_empty() {
                    let answer = std::mem::take(&mut uq.freeform_text);
                    uq.freeform_cursor = 0;
                    answer
                } else {
                    // Freeform row picked but no text entered — ignore.
                    return;
                };
                uq.answers[uq.page] = answer;
                uq.freeform_text.clear();
                uq.freeform_cursor = 0;
                if uq.page + 1 < uq.questions.len() {
                    uq.page += 1;
                    uq.selected = 0;
                    Next::Advance
                } else if uq.questions.len() > 1 {
                    uq.review = true;
                    uq.review_selected = 0;
                    Next::Advance
                } else {
                    Next::Submit
                }
            }
        } else {
            return;
        };

        match next {
            Next::Submit => self.submit_user_question(),
            Next::Cancel => self.cancel_user_question(),
            Next::Advance => {}
        }
    }

    /// Final submit: send the answers and clear state.
    pub fn submit_user_question(&mut self) {
        if let Some(uq) = self.user_question.take() {
            if let Some(tx) = uq.tx {
                let _ = tx.send(uq.answers);
            }
        }
        self.mode = Mode::Normal;
        self.finish_daemon_required_action();
    }

    /// Dismiss the question locally. Daemon cancellation is an explicit
    /// input action so replacing UI state does not answer a pending request.
    pub fn cancel_user_question(&mut self) {
        let child_question = self
            .user_question
            .as_ref()
            .is_some_and(|question| question.subagent.is_some());
        self.user_question = None;
        self.mode = Mode::Normal;
        if child_question {
            self.finish_daemon_required_action();
        } else {
            self.clear_daemon_required_actions();
            self.show_next_daemon_required_action();
        }
    }

    /// Toggle between accept (0) and reject (1) in the goal proposal modal.
    pub fn goal_proposal_toggle(&mut self) {
        if let Some(gp) = self.goal_proposal.as_mut() {
            gp.selected = if gp.selected == 0 { 1 } else { 0 };
        }
    }

    /// Confirm the goal proposal. Accept sends `GoalDecision::Accepted` and
    /// registers the objective as the TUI's active goal; reject sends
    /// `GoalDecision::Rejected`.
    pub fn goal_proposal_confirm(&mut self) {
        if let Some(gp) = self.goal_proposal.take() {
            let accepted = gp.selected == 0;
            if let Some(tx) = gp.tx {
                let decision = if accepted {
                    mew_agent::GoalDecision::Accepted
                } else {
                    mew_agent::GoalDecision::Rejected
                };
                let _ = tx.send(decision);
            }
            if accepted {
                self.set_active_goal(gp.objective);
            }
        }
        self.mode = Mode::Normal;
        self.finish_daemon_required_action();
    }

    /// Cancel the goal proposal. Dropping `tx` without sending makes the
    /// agent's `rx.await` return `Err`, treated as a rejection.
    pub fn cancel_goal_proposal(&mut self) {
        if let Some(gp) = self.goal_proposal.take() {
            if self.daemon_request_id.is_some() {
                if let Some(tx) = gp.tx {
                    let _ = tx.send(mew_agent::GoalDecision::Rejected);
                }
            }
        }
        self.mode = Mode::Normal;
        self.finish_daemon_required_action();
    }

    /// Record the active goal locally (sidebar chip + status bar).
    pub fn set_active_goal(&mut self, objective: String) {
        self.active_goal = Some(GoalView {
            objective,
            status: mew_agent::GoalStatus::Active,
        });
    }

    /// Update the local view of the active goal's status. No-op when no
    /// goal is tracked.
    pub fn update_goal_status(&mut self, status: mew_agent::GoalStatus) {
        if let Some(g) = self.active_goal.as_mut() {
            g.status = status;
        }
    }

    /// Drop the local view of the active goal.
    pub fn clear_active_goal(&mut self) {
        self.active_goal = None;
    }

    /// Open the `/goal` compose modal with the typed objective. If a goal is
    /// already active, the modal warns that it will be replaced.
    pub fn open_goal_compose(&mut self, text: String) {
        self.goal_compose = Some(GoalComposeState {
            title: text.clone(),
            cursor: text.len(),
            undo: editor::UndoHistory::default(),
            original: text,
            replacing: self.active_goal.as_ref().map(|g| g.objective.clone()),
        });
        self.mode = Mode::GoalCompose;
    }

    /// Close the compose modal without setting a goal.
    pub fn close_goal_compose(&mut self) {
        self.goal_compose = None;
        if self.mode == Mode::GoalCompose {
            self.mode = Mode::Normal;
        }
    }
}

fn append_to_part(part: &mut Part, delta: &str) {
    match part {
        Part::Text(tp) => tp.text.push_str(delta),
        Part::Reasoning(rp) => rp.text.push_str(delta),
        _ => {}
    }
}

/// Current dir with `$HOME` collapsed to `~`, for the status pill.
fn short_cwd() -> String {
    let cwd = match std::env::current_dir() {
        Ok(p) => p,
        Err(_) => return String::new(),
    };
    format_cwd(&cwd)
}

fn format_cwd(path: &std::path::Path) -> String {
    if let Some(home) = std::env::var_os("HOME") {
        if let Ok(rest) = path.strip_prefix(std::path::Path::new(&home)) {
            return if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", rest.display())
            };
        }
    }
    path.display().to_string()
}

/// Walk up from cwd to find a `.git/HEAD` and parse the branch name.
/// Returns `None` outside a repo. Used for the status pill.
pub fn current_git_branch() -> Option<String> {
    git_branch_in(&std::env::current_dir().ok()?)
}

fn git_branch_in(cwd: &std::path::Path) -> Option<String> {
    let mut dir = cwd.to_path_buf();
    loop {
        let git = dir.join(".git");
        let metadata = if git.is_file() {
            std::fs::read_to_string(&git).ok().and_then(|content| {
                content
                    .trim()
                    .strip_prefix("gitdir: ")
                    .map(|path| dir.join(path))
            })
        } else {
            Some(git)
        };
        let head = metadata.map(|path| path.join("HEAD"));
        if let Some(Ok(content)) = head.map(std::fs::read_to_string) {
            let content = content.trim();
            if let Some(branch) = content.strip_prefix("ref: refs/heads/") {
                return Some(branch.to_string());
            }
            // Detached HEAD: content is a commit hash.
            if content.len() >= 7 {
                return Some(content[..7].to_string());
            }
            return Some(content.to_string());
        }
        dir = dir.parent()?.to_path_buf();
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn byte_at_display_offset(s: &str, target_col: usize) -> usize {
    let mut col = 0usize;
    for (i, grapheme) in unicode_segmentation::UnicodeSegmentation::grapheme_indices(s, true) {
        let w = unicode_width::UnicodeWidthStr::width(grapheme);
        if col + w > target_col {
            return i;
        }
        col += w;
    }
    s.len()
}

pub use mew_agent::mentions::{
    is_namespace_prefix, parse_file_mentions, parse_namespace_refs, NamespaceRef,
    NAMESPACE_PREFIXES,
};
#[cfg(test)]
mod tests;

pub mod activity;
mod client;
mod drafts;
pub mod editor;
pub mod input;
pub mod pickers;
pub mod slash;
pub mod todos;
mod window;
