use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use mew_hooks::Dispatcher;
use mew_message::{Message, Part, PartBase, Role, SessionId, TextPart, Time};
use mew_provider::{Provider, ReasoningConfig};
use mew_subagents::{SubagentDef, SubagentRunOptions, SubagentRunner};
use mew_tools::tools::flag_important::FlaggedFile;
use mew_tools::SecretSet;
use mew_tools::Tool;

use crate::GoalState;
use ulid::Ulid;

use crate::{prompt_cache::PromptCacheState, AgentEvent, PromptCacheRetention, SessionWriter};

/// A user prompt durably recorded before its turn starts.
pub struct AcceptedPrompt(pub(crate) Box<Message>);

#[derive(Debug, thiserror::Error)]
pub enum PromptAdmissionError {
    #[error("image attachments not supported by the current model")]
    UnsupportedImage,
    #[error("could not save prompt: session has no transcript")]
    MissingTranscript,
    #[error("could not save prompt: {0}")]
    Persistence(#[from] mew_session::SessionError),
}

pub(crate) enum TurnInput {
    New {
        text: String,
        attachments: Vec<Part>,
    },
    Accepted(AcceptedPrompt),
    /// Persisted visible message, with separate enriched text for the model.
    AcceptedEnriched(AcceptedPrompt, String, Vec<mew_message::Part>),
}

/// Session-scoped classifier decision cache. Keyed by
/// `(tool_name, serialized_input)`; values are the classifier's parsed
/// decisions. Cleared on `/clear`.
pub type ClassifierCache = std::sync::Mutex<
    std::collections::HashMap<(String, String), mew_prompts::classifier::ClassifierDecision>,
>;

/// Status of a background subagent task.
pub struct SubagentTask {
    pub name: String,
    pub started_at: i64,
    pub result_rx: Option<
        tokio::sync::oneshot::Receiver<
            Result<mew_subagents::SubagentResult, mew_subagents::SubagentError>,
        >,
    >,
    /// Per-task cancellation token. A child of the agent's own cancel_token,
    /// so cancelling the agent cascades to running subagents, but cancelling
    /// a single subagent does not affect siblings or the agent.
    pub cancel: tokio_util::sync::CancellationToken,
    /// Session id of the subagent's own session file, set when the runner
    /// reports its `Started` event. Used for the session pop-in feature.
    pub child_session_id: Arc<tokio::sync::Mutex<Option<String>>>,
    /// Todo this task is executing, when the spawn was linked to one.
    /// Surfaced in todo_list output, the leak reminder, and the collection
    /// result.
    pub todo_id: Option<usize>,
}

/// Format a collected subagent result for tool output: the text (with any
/// incompleteness warnings prepended and a linked-todo note appended),
/// whether the run succeeded, and the child's turn manifests. Shared by
/// `subagent_start` (sync path) and `subagent_wait`.
pub(crate) fn format_subagent_result(
    collected: Result<(mew_subagents::SubagentResult, Option<usize>), String>,
) -> (String, bool, Vec<mew_message::TurnManifest>) {
    let (result, todo_id) = match collected {
        Ok((result, todo_id)) => (Ok(result), todo_id),
        Err(e) => (Err(e), None),
    };
    let (mut out, success, manifests) = match result {
        Ok(mew_subagents::SubagentResult::Complete {
            text,
            turns_used,
            hit_turn_limit,
            hit_time_limit,
            session_unavailable,
            manifests,
        }) => {
            let mut out = text.trim_end_matches('\n').to_string();
            if hit_turn_limit {
                out.insert_str(
                    0,
                    &format!(
                        "warning: subagent hit max_turns limit ({} turns); result may be incomplete\n\n",
                        turns_used
                    ),
                );
            }
            if hit_time_limit {
                out.insert_str(
                    0,
                    "warning: subagent hit max_duration limit; result may be incomplete\n\n",
                );
            }
            if session_unavailable {
                out.insert_str(
                    0,
                    "warning: subagent transcript could not be written; result is unrecorded\n\n",
                );
            }
            (out, true, manifests)
        }
        Ok(mew_subagents::SubagentResult::Cancelled) => (
            "subagent was cancelled before completion".to_string(),
            false,
            vec![],
        ),
        Ok(mew_subagents::SubagentResult::Error { reason }) => {
            (format!("subagent failed: {}", reason), false, vec![])
        }
        Err(e) => (format!("error: {}", e), false, vec![]),
    };
    if let Some(id) = todo_id {
        out.push_str(&format!(
            "\n\nnote: this task was linked to todo #{} — if the work is finished, \
             mark it done with todo_complete.",
            id
        ));
    }
    (out, success, manifests)
}

/// Lifecycle state of a background shell job.
#[derive(Debug, Clone)]
pub enum ShellJobState {
    Running,
    Completed { exit_code: i32 },
    Failed { reason: String },
    Cancelled,
}

impl ShellJobState {
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::Running)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed { exit_code: 0 } => "completed",
            Self::Completed { .. } => "failed",
            Self::Failed { .. } => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A background shell command tracked as a job. The process runs in a
/// background task that reads stdout/stderr into `output` and updates
/// `state` on exit. Callers use `done` to wait for completion.
#[derive(Clone)]
pub struct ShellJob {
    pub id: String,
    pub command: String,
    pub started_at: i64,
    pub cancel: tokio_util::sync::CancellationToken,
    /// Accumulated stdout + stderr (interleaved). Updated by the
    /// background reader task.
    pub output: Arc<tokio::sync::Mutex<String>>,
    /// Current state. `Running` until the process exits or is cancelled.
    pub state: Arc<tokio::sync::Mutex<ShellJobState>>,
    lifecycle: Arc<tokio::sync::Mutex<()>>,
    /// Notified once when the job reaches a terminal state. Used by
    /// `job_block` to wait without polling.
    pub done: Arc<tokio::sync::Notify>,
    /// Readers could not reach EOF within the bounded drain after process exit.
    pub output_incomplete: Arc<AtomicBool>,
}

/// A bounded UTF-8 chunk from a background job’s accumulated output.
pub struct ShellJobOutput {
    pub output: String,
    pub next_offset: u64,
    pub done: bool,
    pub incomplete: bool,
}

/// The tool a subagent uses to hand its result to the parent. Part of the
/// always-rendered subagent contract, so it is exempt from a def's tool
/// allowlist.
pub(crate) const EXIT_TOOL: &str = "exit_tool";

#[derive(Clone)]
pub struct Agent {
    pub provider: Arc<dyn Provider>,
    pub dispatcher: Arc<dyn Dispatcher>,
    pub session: Option<SessionWriter>,
    pub tools: HashMap<String, Arc<dyn Tool>>,
    pub code_mode: mew_config::CodeModeConfig,
    pub codex_code_mode_models: Arc<std::collections::HashSet<String>>,
    pub(crate) python_session: crate::PythonSession,
    pub(crate) python_exit: Arc<tokio::sync::Mutex<bool>>,
    pub messages: Arc<tokio::sync::Mutex<Vec<Message>>>,
    pub session_id: SessionId,
    pub cwd: PathBuf,
    pub system: String,
    prompt_cache_state: Arc<std::sync::Mutex<PromptCacheState>>,
    prompt_generation: u64,
    pub cancel_token: CancellationToken,
    pub permission_engine: Option<Arc<mew_config::permissions::PermissionEngine>>,
    /// Truncates long reasoning traces and forces a tool call on the
    /// next turn. See `ReasoningTruncator` for the rationale.
    pub reasoning_truncator: crate::reasoning_truncator::ReasoningTruncator,
    /// Master switch for the truncation behaviour. When false, the
    /// truncator is a no-op (its threshold is ignored and its
    /// force-tool flag is never consumed).
    pub reasoning_truncation_enabled: bool,
    /// Default value for `params.max_tokens` when neither the user
    /// nor a dispatcher plugin has set one. 0 = no override (let
    /// the provider pick its own default, e.g. 4096 for Anthropic).
    /// Stored as `i64` to accommodate future heuristic-derived
    /// values; the cast to the wire-level `i32` is saturating — see
    /// the call site in `turn.rs` (clamp happens there, not in the
    /// setter).
    pub default_max_output_tokens: i64,
    pub supports_vision: bool,
    pub input_price: f64,
    pub output_price: f64,
    pub cache_read_price: f64,
    pub cache_write_price: f64,
    pub reasoning_price: f64,
    pub context_window: u32,
    pub compaction_threshold: f64,
    pub keep_turns: usize,
    /// When true, context compaction summarizes dropped turns with `provider`.
    pub compaction_summarize_with_llm: bool,
    /// Hard cap on assistant turns within a single user prompt. `None` means
    /// unlimited; `mew`'s agent builder applies `Config::max_turns`, and the
    /// subagent runner applies the def's `max_turns`.
    pub max_turns: Option<u32>,
    /// Maximum allowed nesting depth for subagent spawning. Top-level sessions
    /// are depth 0; a subagent of a depth-N session would be depth N+1. The
    /// spawn is rejected if N+1 exceeds this cap.
    pub max_subagent_depth: u32,
    /// Maximum subagent runs active at once. `start_subagent` past the cap
    /// fails with a structured error telling the model to collect results
    /// first. 0 disables the cap.
    pub max_concurrent_subagents: u32,
    /// When true, the turn loop reminds the model at turn end about subagent
    /// tasks that were started but never collected with `subagent_wait`.
    pub leak_reminder: bool,
    /// Maximum leak-reminder loop-backs per user turn.
    pub leak_reminder_max: u32,
    /// Leak reminders issued this user turn. Lives on the per-turn clone, so
    /// it resets to the long-lived agent's value (0) each user turn.
    pub leak_reminder_count: u32,
    pub subagent_defs: Vec<SubagentDef>,
    pub subagent_runner: Option<Arc<dyn SubagentRunner>>,
    /// Background subagent tasks: task_id → task.
    pub subagent_tasks: Arc<tokio::sync::Mutex<HashMap<String, SubagentTask>>>,
    /// Where outstanding subagent tasks are persisted (`subagent_tasks.json`
    /// in the session dir). `None` when there's no session writer.
    pub subagent_registry_path: Option<std::path::PathBuf>,
    /// Set once a resumed session's orphaned-task records have been surfaced
    /// to the model. Shared so only the first turn injects them.
    pub subagent_registry_handled: Arc<tokio::sync::Mutex<bool>>,
    /// Background shell jobs: job_id → job. Populated by `shell_background`,
    /// drained by `job_block` / `job_cancel`.
    pub shell_jobs: Arc<tokio::sync::Mutex<HashMap<String, ShellJob>>>,
    /// Directories the agent is allowed to read/write within.
    pub workspace_roots: Vec<PathBuf>,
    /// Additional directories approved for this session.
    pub workspace_allowances: Arc<tokio::sync::Mutex<HashSet<PathBuf>>>,
    pub(crate) force_compact: Arc<tokio::sync::Mutex<bool>>,
    /// Files flagged as important for the session. These survive context
    /// compaction: `Included` files are re-injected as text, `Referenced`
    /// files get a pointer note. Shared with the `flag_important` tool.
    pub flagged_files: Arc<tokio::sync::Mutex<Vec<FlaggedFile>>>,
    /// Secret words and file globs to redact from tool output. Shared (via
    /// `Arc`) with each `ToolCtx` built for a tool call.
    pub secrets: Arc<SecretSet>,
    /// Snapshot store shared with `read` and `edit_hashline` so tags and
    /// seen-line provenance survive across tool calls in a session.
    pub snapshot_store: Arc<dyn mew_hashline::SnapshotStore>,
    /// Session-lived, dependency-enforced todo list. Survives compaction (it's
    /// agent state, not message history) and resume (persisted to
    /// `todos_path`).
    pub todos: Arc<tokio::sync::Mutex<crate::TodoList>>,
    /// Where to persist `todos`. `None` when there's no session (tests,
    /// non-interactive runs that skip the writer).
    pub todos_path: Option<std::path::PathBuf>,
    /// Current reasoning/thinking configuration, if any.
    pub reasoning: Option<ReasoningConfig>,
    /// Human-readable name of the currently applied thinking variant
    /// (`"high"`, `"budget:8192"`, ...), or `None` when thinking is disabled
    /// or the model has no configurable thinking. Mirrors `reasoning` so the
    /// UI can display the active variant without re-deriving it from params.
    pub active_thinking_variant: Option<String>,
    /// Active persona's system-prompt body. Prepended to `self.system` in
    /// the turn loop. `None` when no persona is active (default behavior).
    pub persona_prompt: Option<String>,
    /// Active persona's tool allow-list. `None` = all tools (subject to
    /// `denied_tool_names`); `Some(set)` = only tools whose name is in the
    /// set are sent to the provider.
    pub active_tool_names: Option<HashSet<String>>,
    /// Native page registration shared by every clone of this session's agent.
    pub browser_access: mew_tools::browser::BrowserAccess,
    /// Active persona's tool denylist. Always applied, even when
    /// `active_tool_names` is `None` (so "all tools except X" works).
    /// Empty by default.
    pub denied_tool_names: HashSet<String>,
    /// Active persona's skill allow-list. `None` = all skills; `Some(set)` =
    /// only skills whose name is in the set. Shared with the `Skill` tool
    /// via `Arc` so the tool can gate its `execute` and the agent can
    /// rebuild the system prompt's skills listing.
    pub skill_filter: Arc<tokio::sync::RwLock<Option<HashSet<String>>>>,
    /// Template context shared with the `Skill` tool so templated skills
    /// can render with current model/persona/session info. Updated by
    /// `apply_persona` and `set_model_info`.
    pub template_ctx: Arc<tokio::sync::RwLock<Option<mew_prompts::template::TemplateContext>>>,
    /// Project-local variables from `.mew/project_vars.yaml`. Accessible as
    /// `project_vars` in templates.
    pub project_vars: std::collections::HashMap<String, String>,
    /// All skills discovered at startup. Used by `rebuild_system` to render
    /// the `<available_skills>` block in the system prompt, filtered by the
    /// current `skill_filter`.
    pub skills: Vec<mew_skills::Skill>,
    /// Base system prompt (without the skills XML appended). Stored so
    /// `rebuild_system` can re-derive `self.system` after a persona change
    /// without losing the original context prompt.
    pub base_system: String,
    /// Discovered personas available for explicit user selection.
    pub personas: Vec<mew_personas::Persona>,
    /// Short user messages queued to steer the *running* turn. Injected into
    /// the next provider request (even a tool-call continuation) rather than
    /// starting a new turn. If the turn ends first, the guidance is picked up
    /// by the next turn. Shared via `Arc` so the running turn's clone sees it.
    pub pending_guidance: Arc<tokio::sync::Mutex<VecDeque<String>>>,
    pub(crate) child_guidance: Option<Arc<crate::child_guidance::ChildGuidance>>,
    pub(crate) child_guidance_registry: Option<Arc<crate::runner::ActiveChildren>>,
    /// Active persona name (for display/status). `None` = no persona.
    pub persona_name: Option<String>,
    /// Active persona's autonomous hint for the Auto/Auto+ permission
    /// classifier. Injected into the classifier prompt to steer decisions
    /// (e.g. "this persona is read-only; be strict about shell commands").
    /// `None` = no hint (classifier uses its default prompt).
    pub autonomous_hint: Option<String>,
    /// Active persona's fallback models. Tried in order if the primary
    /// model's provider returns a stream error. `None` or empty = no
    /// fallbacks.
    pub fallback_models: Option<Vec<String>>,
    /// Current model ID (e.g. "deepseek-v4-flash"). Set by the main loop
    /// when building or switching the provider. Used in template context.
    pub model_id: String,
    /// Current provider ID (e.g. "deepseek"). Derived from the provider
    /// name. Used in template context.
    pub provider_id: String,
    /// Provider used by the Auto permission mode to classify tool calls
    /// (the small LLM that decides allow / deny / escalate when the user
    /// has selected Auto mode). `None` → Auto mode falls through to the
    /// user modal at runtime.
    pub classifier_provider: Option<Arc<dyn Provider>>,
    /// Model id to use when calling the classifier provider. Each provider
    /// has a default model if unset; the CLI / config can pin a specific
    /// one (e.g. `gpt-4o-mini` for cost or a local model for privacy).
    pub classifier_model: Option<String>,
    /// Session-scoped cache of classifier decisions, keyed by
    /// `(tool_name, serialized_input)`. Cleared on `/clear`. Subagents
    /// share this cache via the agent reference — there's no per-subagent
    /// classifier provider today.
    pub classifier_cache: Option<Arc<ClassifierCache>>,
    /// Path to the plan file (e.g. `PLAN.md`). When set and the file exists,
    /// it's auto-flagged as important at the start of each turn so it
    /// survives context compaction without the model having to remember.
    /// Set from the session's resolved `plan_path` configuration.
    pub plan_path: Option<PathBuf>,
    /// Optional callback that builds a new provider for a given
    /// `provider/model` string. Used by the turn loop to try fallback
    /// models when the primary provider returns a stream error. The
    /// main loop sets this via `set_provider_builder`; when `None`,
    /// stream errors are fatal (the existing behavior).
    pub provider_builder: Option<Arc<ProviderBuilder>>,
    /// Optional persistent shell session shared with the `bash` tool.
    /// When `Some`, bash commands run in a long-lived shell process so
    /// `cd`, `export`, and other state survive across calls. When
    /// `None`, each bash call spawns a fresh process (the existing
    /// behavior). Set via `set_shell_session`.
    pub shell_session: Option<mew_tools::tools::shell_session::SharedShellSession>,
    /// Per-turn manifest captured at prompt assembly time. Set before
    /// `provider.stream()` in the turn loop (via `pending_manifest.lock()`),
    /// consumed by `start_assistant_message` when the first `PartStart`
    /// creates the assistant `Message`. Backfilled with usage tokens after
    /// `MessageEnd`. Uses `Arc<Mutex>` because `Agent` derives `Clone`
    /// and `handle_provider_event`/`start_assistant_message` take `&self`.
    pub pending_manifest: Arc<std::sync::Mutex<Option<mew_message::TurnManifest>>>,
    /// Token counts for prompt history whose content has not changed.
    pub token_count_cache: Arc<crate::manifest::TokenCountCache>,
    /// Active session goal. When `Some` with `GoalStatus::Active`, the turn
    /// loop injects a continuation prompt at end of turn and loops back
    /// instead of returning. Shared via `Arc<Mutex>` so the `propose_goal`,
    /// `complete_goal`, and `block_goal` tools can mutate it.
    pub goal: Arc<tokio::sync::Mutex<Option<GoalState>>>,
}

/// Builds a new provider for a `provider/model` pair. Used by the turn
/// loop to retry with fallback models when the primary provider fails.
pub type ProviderBuilderFn =
    Box<dyn Fn(&str) -> Result<Arc<dyn mew_provider::Provider>, String> + Send + Sync>;

/// Wrapper around the boxed builder so it can be cloned via `Arc`.
pub struct ProviderBuilder(pub ProviderBuilderFn);

impl Agent {
    pub fn new(
        provider: Arc<dyn Provider>,
        dispatcher: Arc<dyn Dispatcher>,
        session: Option<mew_session::Writer>,
        tools: Vec<Arc<dyn Tool>>,
        session_id: Option<SessionId>,
    ) -> Self {
        let mut tools_map = HashMap::new();
        for tool in tools {
            tools_map.insert(tool.name().to_string(), tool);
        }

        Self {
            provider,
            dispatcher,
            session: session.map(|w| Arc::new(tokio::sync::Mutex::new(w))),
            tools: tools_map,
            code_mode: mew_config::CodeModeConfig::default(),
            codex_code_mode_models: Arc::default(),
            python_session: crate::PythonSession::default(),
            python_exit: Arc::new(tokio::sync::Mutex::new(false)),
            messages: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            session_id: session_id.unwrap_or_default(),
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            system: String::new(),
            prompt_cache_state: Arc::new(std::sync::Mutex::new(PromptCacheState::default())),
            prompt_generation: 0,
            cancel_token: CancellationToken::new(),
            permission_engine: None,
            supports_vision: true,
            input_price: 0.0,
            output_price: 0.0,
            cache_read_price: 0.0,
            cache_write_price: 0.0,
            reasoning_price: 0.0,
            context_window: 0,
            compaction_threshold: 0.85,
            keep_turns: 4,
            compaction_summarize_with_llm: true,
            max_turns: None,
            max_subagent_depth: 1,
            max_concurrent_subagents: 4,
            leak_reminder: true,
            leak_reminder_max: 2,
            leak_reminder_count: 0,
            subagent_defs: Vec::new(),
            // Defaults to enabled with the 5k-token threshold recommended
            // in the publish that motivated this feature. Use
            // `set_reasoning_truncation_threshold(0)` to disable.
            reasoning_truncator: crate::reasoning_truncator::ReasoningTruncator::default(),
            reasoning_truncation_enabled: true,
            default_max_output_tokens: 0,
            subagent_runner: None,
            subagent_tasks: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            subagent_registry_path: None,
            subagent_registry_handled: Arc::new(tokio::sync::Mutex::new(false)),
            shell_jobs: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            workspace_roots: Vec::new(),
            workspace_allowances: Arc::new(tokio::sync::Mutex::new(HashSet::new())),
            force_compact: Arc::new(tokio::sync::Mutex::new(false)),
            flagged_files: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            secrets: Arc::new(SecretSet::default()),
            snapshot_store: Arc::new(mew_hashline::InMemorySnapshotStore::new()),
            todos: Arc::new(tokio::sync::Mutex::new(crate::TodoList::new())),
            todos_path: None,
            reasoning: None,
            active_thinking_variant: None,
            persona_prompt: None,
            active_tool_names: None,
            browser_access: Default::default(),
            denied_tool_names: HashSet::new(),
            skill_filter: Arc::new(tokio::sync::RwLock::new(None)),
            template_ctx: Arc::new(tokio::sync::RwLock::new(None)),
            project_vars: std::collections::HashMap::new(),
            skills: Vec::new(),
            base_system: String::new(),
            personas: Vec::new(),
            pending_guidance: Arc::new(tokio::sync::Mutex::new(VecDeque::new())),
            child_guidance: None,
            child_guidance_registry: None,
            persona_name: None,
            autonomous_hint: None,
            fallback_models: None,
            model_id: String::new(),
            provider_id: String::new(),
            classifier_provider: None,
            classifier_model: None,
            classifier_cache: None,
            plan_path: None,
            provider_builder: None,
            shell_session: None,
            pending_manifest: Arc::new(std::sync::Mutex::new(None)),
            token_count_cache: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            goal: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    /// Set the current model and provider IDs. Used for template context
    /// (so persona/skill/subagent templates can reference `model_id` and
    /// `provider_id`). The main loop calls this after constructing the agent
    /// and whenever the model is switched.
    pub fn set_model_info(&mut self, model_id: &str, provider_id: &str) {
        if (!self.model_id.is_empty() || !self.provider_id.is_empty())
            && (self.model_id != model_id || self.provider_id != provider_id)
        {
            self.prompt_cache_state = Arc::new(std::sync::Mutex::new(PromptCacheState::default()));
            self.prompt_generation = 0;
            self.token_count_cache =
                Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        }
        self.model_id = model_id.to_string();
        self.provider_id = provider_id.to_string();
    }

    pub(crate) fn uses_code_mode(&self) -> bool {
        self.uses_code_mode_for(&self.provider_id, &self.model_id)
    }

    pub(crate) fn python_available(&self) -> bool {
        !self.denied_tool_names.contains("python")
            && self
                .active_tool_names
                .as_ref()
                .is_none_or(|names| !names.is_empty())
    }

    pub(crate) fn python_isolated(&self) -> bool {
        self.code_mode.isolated
            || self.active_tool_names.is_some()
            || !self.denied_tool_names.is_empty()
    }

    pub(crate) fn uses_code_mode_for(&self, provider: &str, model: &str) -> bool {
        self.code_mode.for_model(provider, model).map_or_else(
            || {
                provider == "codex" && self.codex_code_mode_models.contains(model)
                    || model
                        .rsplit('/')
                        .next()
                        .and_then(|name| name.split_once('-'))
                        .is_some_and(|(family, _)| {
                            family.eq_ignore_ascii_case("deepseek")
                                || family.eq_ignore_ascii_case("gemini")
                        })
            },
            |mode| mode == mew_config::CodeMode::Full,
        )
    }

    pub fn set_python_session(&mut self, session: crate::PythonSession) {
        self.python_session = session;
        self.python_session
            .update_policy(self.python_available(), self.python_isolated());
    }

    pub(crate) fn tool_available(&self, name: &str) -> bool {
        self.tools.contains_key(name)
            && (!name.starts_with("browser_") || self.browser_access.is_available())
            // The subagent contract's terminal tool survives a def's allowlist:
            // a restricted child must always be able to report its result, both
            // directly and through the python tool in code mode. An explicit
            // denial still wins.
            && (name == EXIT_TOOL
                || self
                    .active_tool_names
                    .as_ref()
                    .is_none_or(|names| names.contains(name)))
            && !self.denied_tool_names.contains(name)
    }

    pub fn set_permission_engine(
        &mut self,
        engine: Arc<mew_config::permissions::PermissionEngine>,
    ) {
        self.permission_engine = Some(engine);
    }

    /// Switch the runtime permission mode. Called by the `/permissions` slash
    /// command and the `--dangerously-skip-permissions` CLI flag (via the
    /// engine's initial mode). Cheap; takes effect on the next tool call.
    pub fn set_permission_mode(&self, mode: mew_hooks::PermissionMode) {
        if let Some(ref engine) = self.permission_engine {
            engine.set_mode(mode);
        }
    }

    /// Current permission mode (Standard by default if no engine is set).
    pub fn permission_mode(&self) -> mew_hooks::PermissionMode {
        self.permission_engine
            .as_ref()
            .map(|e| e.mode())
            .unwrap_or(mew_hooks::PermissionMode::Standard)
    }

    /// Clear the session-scoped classifier cache. Called on `/clear` and
    /// on `clear_context()` so a fresh context gets fresh classifier
    /// decisions (the old ones were made under different context).
    pub fn clear_classifier_cache(&self) {
        if let Some(ref cache) = self.classifier_cache {
            cache.lock().expect("classifier cache poisoned").clear();
        }
    }

    /// Build a serializable snapshot of the agent's current state. Used
    /// for the per-turn state dump at `<session_dir>/mew.state.json`.
    /// Returned synchronously — no I/O; the caller writes the file.
    pub fn state_snapshot(&self) -> serde_json::Value {
        let msg_count = self.messages.try_lock().map(|m| m.len()).unwrap_or(0);
        let flagged_count = self.flagged_files.try_lock().map(|f| f.len()).unwrap_or(0);
        let todo_count = self.todos.try_lock().map(|t| t.items.len()).unwrap_or(0);
        let classifier_cache_size = self
            .classifier_cache
            .as_ref()
            .and_then(|c| c.try_lock().ok())
            .map(|c| c.len())
            .unwrap_or(0);

        serde_json::json!({
            "session_id": self.session_id.to_string(),
            "permission_mode": self.permission_mode().id(),
            "active_persona": self.persona_name,
            "plan_path": self.plan_path,
            "classifier": {
                "provider": self.classifier_provider.as_ref().map(|p| p.name().to_string()),
                "model": self.classifier_model,
                "cache_size": classifier_cache_size,
            },
            "message_count": msg_count,
            "flagged_files": flagged_count,
            "todo_count": todo_count,
            "tools_registered": self.tools.len(),
        })
    }

    /// Write the state snapshot to `<session_dir>/mew.state.json` for
    /// external introspection (e.g. `cat` from another terminal). No-op if
    /// there's no active session. Atomic write: serializes to a temp file
    /// then renames, so other processes never see a half-written state.
    pub async fn dump_state_to(&self, session_dir: &std::path::Path) {
        let snapshot = self.state_snapshot();
        let path = session_dir.join("mew.state.json");
        let tmp = session_dir.join(".mew.state.json.tmp");
        let bytes = match serde_json::to_vec_pretty(&snapshot) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "failed to serialize state snapshot");
                return;
            }
        };
        if let Err(e) = tokio::fs::write(&tmp, &bytes).await {
            tracing::warn!(error = %e, path = %tmp.display(), "failed to write state dump temp");
            return;
        }
        if let Err(e) = tokio::fs::rename(&tmp, &path).await {
            tracing::warn!(error = %e, "failed to rename state dump temp");
        }
    }

    /// Set the provider (and optional model id) used by Auto mode to classify
    /// tool calls. If a provider isn't set when Auto mode is active,
    /// `classify_permission` returns `None` and the call falls through to
    /// the user modal — the safe default.
    ///
    /// Also initializes the session-scoped classifier cache. Subagents share
    /// the parent's cache via the agent reference (no per-subagent provider
    /// today).
    pub fn set_classifier_provider(&mut self, provider: Arc<dyn Provider>, model: Option<String>) {
        self.classifier_provider = Some(provider);
        self.classifier_model = model;
        self.classifier_cache = Some(Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::new(),
        )));
    }

    /// Set the plan file path. When set and the file exists, it's
    /// auto-flagged as important at the start of each turn so it survives
    /// context compaction.
    pub fn set_plan_path(&mut self, path: impl Into<PathBuf>) {
        self.plan_path = Some(path.into());
    }

    /// Call the configured classifier LLM to decide whether `tool_call`
    /// should be allowed. Returns `None` if no classifier provider is
    /// configured, the call fails, or the response can't be parsed —
    /// callers should treat `None` as "escalate to the user."
    pub async fn classify_permission(
        &self,
        tool_call: &mew_hooks::ToolCall,
    ) -> Option<mew_prompts::classifier::ClassifierDecision> {
        let provider = self.classifier_provider.as_ref()?;
        let sensitivity = self
            .tools
            .get(&tool_call.tool_name)
            .map(|t| t.sensitivity())
            .unwrap_or(mew_tools::Sensitivity::ReadOnly);

        // Check the session-scoped cache first. Key on (tool_name, serialized
        // input) — exact match required. No TTL: decisions don't change
        // within a session; `/clear` empties the cache.
        let cache_key = (
            tool_call.tool_name.clone(),
            serde_json::to_string(&tool_call.input).unwrap_or_default(),
        );
        if let Some(ref cache) = self.classifier_cache {
            if let Some(cached) = cache
                .lock()
                .expect("classifier cache poisoned")
                .get(&cache_key)
                .copied()
            {
                tracing::debug!(tool = %tool_call.tool_name, "classifier cache hit");
                return Some(cached);
            }
        }

        let cwd_str = self.cwd.to_string_lossy();

        let model = self
            .classifier_model
            .clone()
            .unwrap_or_else(|| provider.name().to_string());

        let prompt = mew_prompts::classifier::permission_decision(
            &tool_call.tool_name,
            &tool_call.input,
            sensitivity_label(sensitivity),
            Some(&cwd_str),
            None,
            self.autonomous_hint.as_deref(),
        );

        let request = mew_provider::Request {
            session_id: None,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            model,
            messages: vec![mew_message::Message {
                id: ulid::Ulid::new(),
                session_id: self.session_id,
                role: mew_message::Role::User,
                parts: vec![mew_message::Part::Text(mew_message::TextPart {
                    base: mew_message::PartBase {
                        id: ulid::Ulid::new(),
                        message_id: ulid::Ulid::new(),
                        session_id: self.session_id,
                    },
                    text: prompt,
                    synthetic: true,
                })],
                time: mew_message::Time {
                    created: chrono::Utc::now().timestamp_millis(),
                    completed: None,
                },
                assistant: None,
            }],
            tools: Vec::new(),
            system: String::new(),
            reasoning: None,
            params: Some(mew_provider::ChatParams {
                temperature: Some(0.0),
                max_tokens: Some(8),
                ..Default::default()
            }),
            headers: http::HeaderMap::new(),
            supports_vision: self.supports_vision,
        };

        let stream = match provider.stream_auxiliary(request).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "classifier provider error; escalating to user");
                return None;
            }
        };

        // Collect text from the response stream.
        use futures::StreamExt;
        let mut text = String::new();
        let mut stream = stream;
        while let Some(event) = stream.next().await {
            if let mew_provider::ProviderEvent::PartDelta { delta, .. } = event {
                text.push_str(&delta);
            }
        }

        let decision = mew_prompts::classifier::ClassifierDecision::parse(&text);
        if decision.is_none() {
            tracing::warn!(
                classifier_text = %text,
                "classifier response could not be parsed; escalating to user"
            );
        }
        // Cache successful decisions so repeated tool calls with the same
        // input don't hit the classifier. Only successful parses are cached
        // (None means "couldn't parse" — let the next call try again).
        if let Some(d) = decision {
            if let Some(ref cache) = self.classifier_cache {
                const MAX_CLASSIFIER_CACHE: usize = 512;
                let mut guard = cache.lock().expect("classifier cache poisoned");
                if guard.len() >= MAX_CLASSIFIER_CACHE {
                    guard.clear();
                }
                guard.insert(cache_key, d);
            }
        }
        decision
    }

    pub fn set_system(&mut self, system: String) {
        self.base_system = system.clone();
        self.rebuild_system();
    }

    /// Set the provider's prompt-cache retention window. `Unknown` is the
    /// conservative default: prompt refreshes wait for compaction after the
    /// first request because the provider's cache lifetime is unknown.
    pub fn set_prompt_cache_retention(&self, retention: PromptCacheRetention) {
        self.prompt_cache_state
            .lock()
            .expect("prompt cache state poisoned")
            .set_retention(retention);
    }

    pub fn prompt_cache_retention(&self) -> PromptCacheRetention {
        self.prompt_cache_state
            .lock()
            .expect("prompt cache state poisoned")
            .retention()
    }

    /// Append a persisted system-level session notice. This is conversation
    /// history, deliberately separate from the static system prompt.
    pub async fn append_system_message(&self, text: impl Into<String>) {
        let message_id = ulid::Ulid::new();
        let session_id = self.session_id;
        let message = mew_message::Message {
            id: message_id,
            session_id,
            role: mew_message::Role::System,
            parts: vec![mew_message::Part::Text(mew_message::TextPart {
                base: mew_message::PartBase {
                    id: ulid::Ulid::new(),
                    message_id,
                    session_id,
                },
                text: text.into(),
                synthetic: true,
            })],
            time: mew_message::Time {
                created: chrono::Utc::now().timestamp_millis(),
                completed: Some(chrono::Utc::now().timestamp_millis()),
            },
            assistant: None,
        };
        self.append_message(message).await;
    }

    /// Discover tools registered by plugins (via `on_register_tools`) and
    /// merge them into the agent's tool registry. Idempotent — calling
    /// twice won't double-register tools. Plugin tools default to
    /// `Sensitivity::Mutating` since their effects are unknown to the host.
    pub async fn register_plugin_tools(&mut self) {
        let registrations = self.dispatcher.on_register_tools().await;
        for reg in registrations {
            if self.tools.contains_key(&reg.name) {
                tracing::warn!(
                    plugin_tool = %reg.name,
                    "plugin tried to register a tool that already exists; skipping"
                );
                continue;
            }
            let tool: Arc<dyn mew_tools::Tool> = Arc::new(PluginTool::new(reg));
            self.tools.insert(tool.name().to_string(), tool);
        }
    }

    /// Set the discovered skills. Triggers a system-prompt rebuild so the
    /// `<available_skills>` block reflects the active persona's filter.
    pub fn set_skills(&mut self, skills: Vec<mew_skills::Skill>) {
        self.skills = skills;
        // template_ctx is a snapshot shared with the Skill tool; without this
        // refresh it would keep the skill list from when the persona applied.
        if let Ok(mut g) = self.template_ctx.try_write() {
            if let Some(ctx) = g.as_mut() {
                ctx.available_skills = mew_prompts::template::SkillInfo::from_skills(&self.skills);
            }
        }
        self.rebuild_system();
    }

    /// Set the discovered personas available for explicit user selection.
    pub fn set_personas(&mut self, personas: Vec<mew_personas::Persona>) {
        self.personas = personas;
    }

    /// Set the provider builder callback used by the turn loop to try
    /// fallback models when the primary provider returns a stream error.
    /// When not set, stream errors are fatal (the existing behavior).
    /// The builder receives a `provider/model` string and returns a
    /// new provider, or an error message.
    pub fn set_provider_builder(&mut self, builder: ProviderBuilderFn) {
        self.provider_builder = Some(Arc::new(ProviderBuilder(builder)));
    }

    /// Set the persistent shell session. When set, the `bash` tool uses
    /// it instead of spawning a fresh process for each command. This
    /// means `cd`, `export`, and other state survive across calls.
    pub fn set_shell_session(
        &mut self,
        session: mew_tools::tools::shell_session::SharedShellSession,
    ) {
        self.shell_session = Some(session);
    }

    /// Rebuild `self.system` from `self.base_system` + the current skills
    /// listing (filtered by the active persona's skill allow-list). Called
    /// automatically by `set_skills`, `apply_persona`, and `clear_persona`.
    /// Exposed for callers that mutate filters out of band.
    pub fn rebuild_system(&mut self) {
        let should_rebuild = self
            .prompt_cache_state
            .lock()
            .expect("prompt cache state poisoned")
            .request_rebuild(Instant::now());
        if !should_rebuild {
            return;
        }

        self.rebuild_system_now();
    }

    fn rebuild_system_now(&mut self) {
        let filter = self.skill_filter.try_read().ok().and_then(|g| g.clone());
        let allowed = filter.as_ref();
        let mut visible: Vec<&mew_skills::Skill> = self
            .skills
            .iter()
            .filter(|s| allowed.is_none_or(|set| set.contains(&s.name)))
            .collect();
        visible.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        let mut out = self.base_system.clone();
        if !visible.is_empty() {
            out.push_str(&build_skills_xml(&visible));
        }
        self.system = out.clone();
        self.prompt_generation = self
            .prompt_cache_state
            .lock()
            .expect("prompt cache state poisoned")
            .mark_rebuilt(out);
    }

    pub(crate) fn sync_system_prompt(&mut self) {
        let state = self
            .prompt_cache_state
            .lock()
            .expect("prompt cache state poisoned");
        let generation = state.generation();
        let rebuild_pending = state.rebuild_pending();
        let applied_system = (generation != self.prompt_generation)
            .then(|| state.applied_system())
            .flatten();
        drop(state);
        if generation != self.prompt_generation {
            if rebuild_pending {
                if let Some(applied_system) = applied_system {
                    self.system = applied_system;
                    self.prompt_generation = generation;
                }
            } else {
                self.rebuild_system_now();
            }
        }
    }

    pub(crate) fn apply_deferred_system_rebuild_if_safe(&mut self) {
        let should_rebuild = self
            .prompt_cache_state
            .lock()
            .expect("prompt cache state poisoned")
            .apply_pending_if_safe(Instant::now());
        if should_rebuild {
            self.rebuild_system_now();
        }
    }

    pub(crate) fn apply_deferred_system_rebuild_after_compaction(&mut self) {
        let should_rebuild = self
            .prompt_cache_state
            .lock()
            .expect("prompt cache state poisoned")
            .apply_pending_after_compaction();
        if should_rebuild {
            self.rebuild_system_now();
        }
    }

    pub(crate) fn mark_prompt_request_sent(&self) {
        self.prompt_cache_state
            .lock()
            .expect("prompt cache state poisoned")
            .mark_request_sent(Instant::now());
    }

    pub(crate) fn is_prefix_mutation_safe(&self) -> bool {
        self.prompt_cache_state
            .lock()
            .expect("prompt cache state poisoned")
            .is_prefix_mutation_safe(Instant::now())
    }

    /// Activate a persona. Sets the persona prompt (prepended to `self.system`
    /// in the turn loop), filters the tool set (allowlist + denylist), gates
    /// the skills the model can see/load, and records the persona name for
    /// display.
    ///
    /// Returns the persona's pinned model (if any) so the caller can rebuild
    /// the provider.
    pub fn apply_persona(&mut self, persona: &mew_personas::Persona) -> Option<String> {
        self.persona_name = Some(persona.name.clone());
        self.autonomous_hint = persona.config.autonomous_hint.clone();
        self.fallback_models = persona.config.fallback_models.clone();

        // Compute tool filters before rendering the prompt so a templated
        // persona body can reference the effective toolset.
        self.active_tool_names = persona.config.tools.as_ref().map(|tools| {
            let expanded = expand_tool_tags(tools, &self.tools);
            expanded.into_iter().collect::<HashSet<_>>()
        });
        self.denied_tool_names = persona
            .config
            .tools_deny
            .as_ref()
            .map(|d| d.iter().cloned().collect::<HashSet<_>>())
            .unwrap_or_default();
        self.python_session
            .update_policy(self.python_available(), self.python_isolated());

        // Build the template context once: used for rendering the persona
        // body (if templated) and shared with the Skill tool for templated
        // skills.
        let mut tool_names: Vec<String> = self.tools.keys().cloned().collect();
        tool_names.sort_unstable();
        let (tools, denied_tools) = mew_prompts::template::TemplateContext::compute_tools(
            &tool_names,
            &self.active_tool_names,
            &self.denied_tool_names,
        );
        let ctx = mew_prompts::template::TemplateContext {
            supports_vision: self.supports_vision,
            persona_name: persona.name.clone(),
            model_id: self.model_id.clone(),
            provider_id: self.provider_id.clone(),
            session_id: self.session_id.to_string(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            current_date: mew_prompts::template::TemplateContext::today(),
            tools,
            denied_tools,
            available_skills: mew_prompts::template::SkillInfo::from_skills(&self.skills),
            project_vars: self.project_vars.clone(),
            available_subagents: {
                let mut subagents: Vec<_> = self
                    .subagent_defs
                    .iter()
                    .map(|d| mew_prompts::template::SubagentInfo {
                        name: d.name.clone(),
                        description: d.description.clone(),
                    })
                    .collect();
                subagents.sort_unstable_by(|left, right| left.name.cmp(&right.name));
                subagents
            },
            ..Default::default()
        };

        self.persona_prompt = if persona.body.is_empty() {
            None
        } else if persona.config.template == Some(true) {
            Some(mew_prompts::persona::render_with_context(
                &persona.body,
                &ctx,
            ))
        } else {
            Some(persona.body.clone())
        };
        // Update the shared template context so templated skills can render
        // with the same model/persona/session info the persona used.
        if persona.config.template == Some(true) {
            if let Ok(mut g) = self.template_ctx.try_write() {
                *g = Some(ctx);
            }
        } else if let Ok(mut g) = self.template_ctx.try_write() {
            *g = None;
        }
        // Block in-line to update the shared skill filter. The Skill tool
        // shares the same Arc and reads it on every execute; the system
        // prompt rebuild below picks up the new filter too.
        if let Some(skills) = persona.config.skills.as_ref() {
            let allow = skills.iter().cloned().collect::<HashSet<_>>();
            if let Ok(mut g) = self.skill_filter.try_write() {
                *g = Some(allow);
            }
        } else if let Ok(mut g) = self.skill_filter.try_write() {
            *g = None;
        }
        self.rebuild_system();
        persona.config.model.clone()
    }

    /// Clear the active persona, restoring full tool access, the denylist
    /// default (empty), and the unfiltered skills list.
    pub fn clear_persona(&mut self) {
        self.persona_name = None;
        self.persona_prompt = None;
        self.active_tool_names = None;
        self.denied_tool_names.clear();
        self.python_session
            .update_policy(self.python_available(), self.python_isolated());
        self.autonomous_hint = None;
        self.fallback_models = None;
        if let Ok(mut g) = self.skill_filter.try_write() {
            *g = None;
        }
        self.rebuild_system();
    }

    pub fn set_reasoning(&mut self, config: Option<ReasoningConfig>) {
        self.reasoning = config;
    }

    /// Set the human-readable name of the currently applied thinking variant.
    /// Kept separate from `set_reasoning` so callers can track the display
    /// name without coupling it to the opaque `ReasoningConfig.params`.
    pub fn set_active_thinking_variant(&mut self, variant: Option<String>) {
        self.active_thinking_variant = variant;
    }

    /// The name of the currently applied thinking variant, if any.
    pub fn active_thinking_variant(&self) -> Option<&str> {
        self.active_thinking_variant.as_deref()
    }

    /// Set the approximate-token threshold above which reasoning traces
    /// are truncated. Pass `0` to disable truncation entirely.
    pub fn set_reasoning_truncation_threshold(&mut self, threshold: u32) {
        self.reasoning_truncator.threshold = threshold;
    }

    /// Enable or disable the reasoning-truncation behaviour entirely.
    pub fn set_reasoning_truncation_enabled(&mut self, enabled: bool) {
        self.reasoning_truncation_enabled = enabled;
    }

    /// Set the default `max_output_tokens` used when no plugin
    /// dispatches one. `value < 0` is clamped to 0 (which disables
    /// the override — let the provider pick). Values exceeding
    /// `i32::MAX` are stored verbatim and saturated to `i32::MAX` at
    /// the `turn.rs` call site.
    pub fn set_default_max_output_tokens(&mut self, value: i64) {
        self.default_max_output_tokens = if value < 0 { 0 } else { value };
    }

    /// Walk `msg`'s parts; for each `ReasoningPart`, ask the truncator
    /// whether the text exceeds its threshold and (if so) replace it
    /// in place with the truncated form. Returns `true` if any part
    /// was truncated — the caller is responsible for forging an
    /// acknowledgement message and marking the truncator.
    pub fn maybe_truncate_reasoning_in_place(&mut self, msg: &mut mew_message::Message) -> bool {
        let mut truncated_any = false;
        for part in msg.parts.iter_mut() {
            if let mew_message::Part::Reasoning(rp) = part {
                if let Some(new_text) = self.reasoning_truncator.maybe_truncate(&rp.text) {
                    rp.text = new_text;
                    // Clear signature so Anthropic replay never rejects mutated thinking text.
                    rp.signature = None;
                    truncated_any = true;
                }
            }
        }
        truncated_any
    }

    /// Consume the truncator's "force tool call next" flag. Returns
    /// `true` if the next model request should set `tool_choice: required`.
    pub fn take_force_tool_choice(&mut self) -> bool {
        self.reasoning_truncator.take_force_tool_choice()
    }

    pub async fn load_messages(&self, messages: Vec<Message>) {
        // Session history is lossless, while the model-visible context may
        // start at the latest persisted compaction marker.
        let mut context = crate::turn::context_from_history(messages);
        // Repair orphaned Pending tool calls — these arise when a session
        // was interrupted mid-turn (crash, kill, daemon restart). The
        // assistant message has a ToolCallPart in Pending state but no
        // corresponding ToolResultPart. Wire builders skip Pending calls,
        // but repairing them here also keeps the session history consistent
        // and gives the model context about the failed tool.
        crate::turn::repair_orphaned_tool_calls(&mut context, self.session_id);
        for message in &mut context {
            if let Some(manifest) = message
                .assistant
                .as_mut()
                .and_then(|meta| meta.manifest.as_mut())
            {
                crate::manifest::compact_manifest(manifest);
            }
        }
        *self.messages.lock().await = context;
        // Clear the token count cache — message IDs may have changed on
        // session resume or after compaction.
        self.token_count_cache.lock().unwrap().clear();
    }

    pub(crate) async fn session_dir(&self) -> Option<std::path::PathBuf> {
        let session = self.session.as_ref()?;
        let writer = session.lock().await;
        writer.path().parent().map(std::path::Path::to_path_buf)
    }

    pub(crate) async fn flagged_files_path(&self) -> Option<std::path::PathBuf> {
        Some(self.session_dir().await?.join("flagged-files.json"))
    }

    pub async fn restore_flagged_files(&self) -> std::io::Result<()> {
        let Some(path) = self.flagged_files_path().await else {
            return Ok(());
        };
        let files = mew_tools::tools::flag_important::load_flagged_files(&path)
            .await
            .map_err(|error| std::io::Error::new(error.kind(), format!(
                "cannot read flagged files at {}: {error}; repair the file or move it aside to discard the saved flags",
                path.display()
            )))?;
        if let Some(files) = files {
            *self.flagged_files.lock().await = files;
        }
        Ok(())
    }

    pub async fn unflag_file(&self, path: &str) -> std::io::Result<Vec<FlaggedFile>> {
        let state_path = self.flagged_files_path().await;
        let mut files = self.flagged_files.lock().await;
        let mut next = files.clone();
        let removed_path = files
            .iter()
            .find(|file| file.path.display().to_string() == path)
            .map(|file| file.path.clone())
            .unwrap_or_else(|| std::path::PathBuf::from(path));
        next.retain(|file| file.path.display().to_string() != path);
        if let Some(state_path) = state_path {
            mew_tools::tools::flag_important::save_explicit_unflag(
                &state_path,
                &next,
                &removed_path,
            )
            .await?;
        }
        *files = next;
        Ok(files.clone())
    }

    pub(crate) async fn flag_file_if_absent(&self, file: FlaggedFile) -> std::io::Result<()> {
        let state_path = self.flagged_files_path().await;
        let mut files = self.flagged_files.lock().await;
        if files.iter().any(|existing| existing.path == file.path) {
            return Ok(());
        }
        if let Some(path) = &state_path {
            if mew_tools::tools::flag_important::is_explicitly_unflagged(path, &file.path).await? {
                return Ok(());
            }
        }
        let mut next = files.clone();
        next.push(file);
        if let Some(state_path) = state_path {
            mew_tools::tools::flag_important::save_flagged_files(&state_path, &next).await?;
        }
        *files = next;
        Ok(())
    }

    /// Read this agent's persisted session metadata, if any.
    pub async fn session_meta(&self) -> Option<mew_session::Meta> {
        let session = self.session.as_ref()?;
        match session.lock().await.meta().await {
            Ok(meta) => meta,
            Err(error) => {
                tracing::warn!(%error, "could not read session metadata");
                None
            }
        }
    }

    pub async fn force_compact(&self) {
        *self.force_compact.lock().await = true;
    }

    /// Commit a clear marker to the session log, then reset live context.
    /// The full transcript remains available, and resume reconstructs the
    /// model's context from the marker.
    ///
    /// Permission caches are tied to the *session* lifetime (the JSONL log),
    /// not the *context* (what the model sees this turn), so they survive
    /// `/clear`. Both `permission_engine.session_allows` (the HashSet backing
    /// the `AllowSession` keypress in the permission modal) and
    /// `workspace_allowances` (the set of directories outside workspace
    /// roots the user has granted access to) persist. This is deliberate:
    /// a "session" is the JSONL log; a "context" is the visible turn.
    /// Clearing the latter doesn't invalidate the user's prior grants
    /// within the former. Pinned by
    /// `tests::test_clear_context_preserves_permission_caches`.
    pub async fn clear_context(&self) -> Result<(), mew_session::SessionError> {
        if let Some(session) = &self.session {
            let now = chrono::Utc::now().timestamp_millis();
            let msg_id = Ulid::new();
            let marker = Message {
                id: msg_id,
                session_id: self.session_id,
                role: Role::User,
                parts: vec![Part::Text(TextPart {
                    base: PartBase {
                        id: Ulid::new(),
                        message_id: msg_id,
                        session_id: self.session_id,
                    },
                    text: crate::turn::CONTEXT_CLEARED_TEXT.into(),
                    synthetic: true,
                })],
                time: Time {
                    created: now,
                    completed: None,
                },
                assistant: None,
            };
            session.lock().await.write_context_marker(&marker).await?;
        }
        self.messages.lock().await.clear();
        self.clear_classifier_cache();
        Ok(())
    }

    /// Resolve the configured plan path against the session working directory.
    /// Returns `None` when no `plan_path` is configured. Relative paths are
    /// joined onto the session cwd; absolute paths are used as-is.
    pub fn resolved_plan_path(&self) -> Option<PathBuf> {
        self.plan_path.as_ref().map(|plan_path| {
            if plan_path.is_absolute() {
                plan_path.clone()
            } else {
                self.cwd.join(plan_path)
            }
        })
    }

    pub fn run(&self, prompt: String) -> mpsc::Receiver<AgentEvent> {
        self.run_with_parts(prompt, vec![], None)
    }

    /// Start a turn with an optional per-turn cancellation token. If no token
    /// is supplied, a fresh one is created. Shared-session callers pass a token
    /// so that cancelling one turn does not poison all future turns.
    pub fn run_with_parts(
        &self,
        prompt: String,
        attachments: Vec<Part>,
        cancel_token: Option<CancellationToken>,
    ) -> mpsc::Receiver<AgentEvent> {
        self.start_turn(
            TurnInput::New {
                text: prompt,
                attachments,
            },
            cancel_token,
        )
    }

    pub async fn accept_prompt(
        &self,
        prompt: String,
        attachments: Vec<Part>,
        request_id: &str,
    ) -> Result<AcceptedPrompt, PromptAdmissionError> {
        let message = self.build_prompt_message(prompt, attachments)?;
        self.persist_prompt(&message, request_id).await?;
        Ok(AcceptedPrompt(Box::new(message)))
    }

    pub(crate) async fn persist_prompt(
        &self,
        message: &Message,
        request_id: &str,
    ) -> Result<(), PromptAdmissionError> {
        let session = self
            .session
            .as_ref()
            .ok_or(PromptAdmissionError::MissingTranscript)?;
        session
            .lock()
            .await
            .write_prompt(message, request_id)
            .await?;
        Ok(())
    }

    pub fn run_accepted_prompt(
        &self,
        prompt: AcceptedPrompt,
        cancel_token: CancellationToken,
    ) -> mpsc::Receiver<AgentEvent> {
        self.start_turn(TurnInput::Accepted(prompt), Some(cancel_token))
    }

    pub fn run_accepted_prompt_with_parts(
        &self,
        prompt: AcceptedPrompt,
        text: String,
        attachments: Vec<mew_message::Part>,
        cancel_token: CancellationToken,
    ) -> mpsc::Receiver<AgentEvent> {
        self.start_turn(
            TurnInput::AcceptedEnriched(prompt, text, attachments),
            Some(cancel_token),
        )
    }

    fn start_turn(
        &self,
        input: TurnInput,
        cancel_token: Option<CancellationToken>,
    ) -> mpsc::Receiver<AgentEvent> {
        let auto_plan = self.resolved_plan_path().filter(|path| path.exists());

        // Write a state snapshot to <session_dir>/mew.state.json for
        // external introspection. Spawned as a background task so it
        // doesn't block the turn loop.
        if let Some(ref session) = self.session {
            if let Ok(w) = session.try_lock() {
                let dir = w.path().parent().map(|p| p.to_path_buf());
                if let Some(dir) = dir {
                    let agent = self.clone();
                    tokio::spawn(async move {
                        agent.dump_state_to(&dir).await;
                    });
                }
            }
        }

        let (tx, rx) = mpsc::channel(256);
        let mut agent = self.clone();
        agent.sync_system_prompt();
        agent.cancel_token = cancel_token.unwrap_or_default();

        tokio::spawn(async move {
            if let Some(path) = auto_plan {
                if let Err(error) = agent
                    .flag_file_if_absent(FlaggedFile {
                        path,
                        mode: mew_tools::tools::flag_important::FlagMode::Included,
                    })
                    .await
                {
                    let _ = tx
                        .send(AgentEvent::Error(format!(
                            "Could not save the automatic plan flag: {error}"
                        )))
                        .await;
                    return;
                }
            }
            if let Err(e) = agent.run_loop(input, tx).await {
                tracing::error!("agent loop ended with error: {}", e);
            }
        });

        rx
    }

    /// Queue a short user message to steer the running turn. The next provider
    /// request (including a tool-call continuation) includes it as a user
    /// message. If a turn is not running, the guidance is picked up by the next
    /// turn. Safe to call from any thread; the queue is shared via `Arc`.
    pub async fn enqueue_guidance(&self, text: String) {
        if text.trim().is_empty() {
            return;
        }
        self.pending_guidance.lock().await.push_back(text);
    }

    /// Drain and append any queued guidance as user messages. Called at the top
    /// of each turn-loop iteration so guidance lands in the next request.
    pub(crate) async fn drain_guidance(&self) {
        let pending: Vec<String> = {
            let mut queue = self.pending_guidance.lock().await;
            queue.drain(..).collect()
        };
        for text in pending {
            let msg_id = ulid::Ulid::new();
            let parts = vec![Part::Text(TextPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: msg_id,
                    session_id: self.session_id,
                },
                text,
                synthetic: true,
            })];
            self.append_message(Message {
                id: msg_id,
                session_id: self.session_id,
                role: Role::User,
                parts,
                time: Time {
                    created: chrono::Utc::now().timestamp_millis(),
                    completed: None,
                },
                assistant: None,
            })
            .await;
        }
    }

    /// Persist the outstanding-task registry to `<session>/subagent_tasks.json`.
    /// Best-effort: failures are logged, not surfaced. Static so the event
    /// pump (which owns clones, not `&self`) can call it when the child
    /// session id lands.
    pub(crate) async fn persist_subagent_registry(
        tasks: &Arc<tokio::sync::Mutex<HashMap<String, SubagentTask>>>,
        path: &Option<std::path::PathBuf>,
    ) {
        let Some(path) = path else { return };
        let mut records = Vec::new();
        {
            let tasks = tasks.lock().await;
            for (id, t) in tasks.iter() {
                records.push(crate::subagent_registry::SubagentTaskRecord {
                    task_id: id.clone(),
                    name: t.name.clone(),
                    todo_id: t.todo_id,
                    child_session_id: t.child_session_id.lock().await.clone(),
                    started_at: t.started_at,
                });
            }
        }
        if let Err(e) = crate::subagent_registry::save(path, &records).await {
            tracing::warn!(error = %e, "failed to persist subagent task registry");
        }
    }

    /// Spawn a subagent in the background. Returns a task ID immediately.
    /// `todo_id` links the task to a todo: the link shows up in todo_list
    /// output, the leak reminder, and the collection result.
    pub async fn start_subagent(
        &self,
        name: &str,
        prompt: &str,
        model: Option<&str>,
        todo_id: Option<usize>,
        ev_tx: &mpsc::Sender<AgentEvent>,
    ) -> Result<String, String> {
        let def = self
            .subagent_defs
            .iter()
            .find(|d| d.name == name)
            .ok_or_else(|| format!("unknown subagent: {}", name))?
            .clone();

        if let Some(id) = todo_id {
            if self.todos.lock().await.get(id).is_none() {
                return Err(format!("cannot link subagent: no todo with id {}", id));
            }
        }

        // Depth cap: parent's depth + 1 must not exceed max_subagent_depth.
        // Top-level sessions are depth 0; their direct subagents are depth 1.
        let parent_depth = self.session_depth().await;
        if parent_depth + 1 > self.max_subagent_depth {
            return Err(format!(
                "subagent nesting depth exceeded (parent depth {}, max {})",
                parent_depth, self.max_subagent_depth
            ));
        }

        let runner = self
            .subagent_runner
            .clone()
            .ok_or_else(|| "no subagent runner configured".to_string())?;

        let task_id = format!("sa_{}", ulid::Ulid::new());
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        // Per-task child of the agent's cancel token. Cancelling the agent
        // cascades to all subagents; cancelling a single subagent only stops
        // that one.
        let task_cancel = self.cancel_token.child_token();
        let child_session_id_slot = Arc::new(tokio::sync::Mutex::new(None::<String>));

        // Check cap and reserve the task slot atomically before spawning.
        {
            let mut tasks = self.subagent_tasks.lock().await;
            if self.max_concurrent_subagents > 0 {
                let active = tasks.len() as u32;
                if active >= self.max_concurrent_subagents {
                    return Err(format!(
                        "subagent concurrency cap reached ({} of {} running or uncollected); \
                         call subagent_wait (task_ids or all) to collect results first",
                        active, self.max_concurrent_subagents
                    ));
                }
            }
            tasks.insert(
                task_id.clone(),
                SubagentTask {
                    name: name.to_string(),
                    started_at: chrono::Utc::now().timestamp_millis(),
                    result_rx: Some(result_rx),
                    cancel: task_cancel.clone(),
                    child_session_id: child_session_id_slot.clone(),
                    todo_id,
                },
            );
        }

        let cancel = task_cancel;
        let prompt = prompt.to_string();
        let model = model.map(|s| s.to_string());
        let call_id = task_id.clone();
        let name_clone = name.to_string();
        let ev_tx_clone = ev_tx.clone();
        let parent_session_id = self.session_id;
        let child_session_id_slot = Arc::new(tokio::sync::Mutex::new(None::<String>));
        let child_id_for_pump = child_session_id_slot.clone();
        let tasks_for_pump = self.subagent_tasks.clone();
        let registry_path_for_pump = self.subagent_registry_path.clone();

        tokio::spawn(async move {
            let (event_tx, mut event_rx) = mpsc::channel(256);
            let pump_cid = call_id.clone();
            let pump_child_id = child_id_for_pump;

            // Pump events to parent in a background task. The first event
            // (Started) carries the real child session id; we record it for
            // future pop-in and use it in the AgentEvent translation.
            let pump = tokio::spawn(async move {
                while let Some(event) = event_rx.recv().await {
                    let agent_event = match event {
                        mew_subagents::SubagentEvent::Started {
                            child_session_id,
                            display_name,
                        } => {
                            *pump_child_id.lock().await = Some(child_session_id.clone());
                            // Re-persist now that the child session id is known.
                            Self::persist_subagent_registry(
                                &tasks_for_pump,
                                &registry_path_for_pump,
                            )
                            .await;
                            AgentEvent::SubagentStart {
                                parent_call_id: pump_cid.clone(),
                                name: name_clone.clone(),
                                child_session_id,
                                display_name,
                            }
                        }
                        mew_subagents::SubagentEvent::Finished {
                            child_session_id,
                            outcome,
                            manifests,
                        } => AgentEvent::SubagentEnd {
                            parent_call_id: pump_cid.clone(),
                            child_session_id,
                            outcome,
                            manifests,
                        },
                        mew_subagents::SubagentEvent::TextDelta { text } => {
                            AgentEvent::SubagentProgress {
                                parent_call_id: pump_cid.clone(),
                                child_event: Box::new(AgentEvent::Provider(
                                    mew_provider::ProviderEvent::PartDelta {
                                        part_id: ulid::Ulid::new(),
                                        field: "text",
                                        delta: text,
                                    },
                                )),
                            }
                        }
                        mew_subagents::SubagentEvent::ToolStart { call_id, .. } => {
                            AgentEvent::SubagentProgress {
                                parent_call_id: pump_cid.clone(),
                                child_event: Box::new(AgentEvent::ToolStart { call_id }),
                            }
                        }
                        mew_subagents::SubagentEvent::ToolEnd { call_id, success } => {
                            AgentEvent::SubagentProgress {
                                parent_call_id: pump_cid.clone(),
                                child_event: Box::new(AgentEvent::ToolEnd { call_id, success }),
                            }
                        }
                        mew_subagents::SubagentEvent::Progress {
                            tool_name, message, ..
                        } => AgentEvent::SubagentStatus {
                            parent_call_id: pump_cid.clone(),
                            tool_name,
                            message,
                        },
                        mew_subagents::SubagentEvent::AskUser {
                            mut source,
                            call_id,
                            questions,
                            tx,
                        } => {
                            // Link nested questions to the visible root task while
                            // retaining the actual child that owns the answer channel.
                            source.parent_call_id = pump_cid.clone();
                            AgentEvent::SubagentAskUser {
                                source,
                                call_id,
                                questions,
                                tx,
                            }
                        }
                        mew_subagents::SubagentEvent::WorkspacePermissionRequest { path, tx } => {
                            AgentEvent::WorkspacePermissionRequest { path, tx }
                        }
                        mew_subagents::SubagentEvent::PermissionRequest {
                            tool_name,
                            call_id,
                            input,
                            tx,
                        } => AgentEvent::SubagentPermissionRequest {
                            parent_call_id: pump_cid.clone(),
                            call: mew_hooks::ToolCall {
                                tool_name,
                                call_id,
                                input,
                            },
                            tx,
                        },
                    };
                    let _ = ev_tx_clone.send(agent_event).await;
                }
            });

            let result = runner
                .run(SubagentRunOptions {
                    def: &def,
                    prompt,
                    parent_call_id: call_id,
                    parent_session_id,
                    event_tx,
                    cancel,
                    model,
                    parent_depth,
                })
                .await;

            let _ = pump.await;
            let _ = result_tx.send(result);
        });

        Self::persist_subagent_registry(&self.subagent_tasks, &self.subagent_registry_path).await;

        Ok(task_id)
    }

    /// Cancel a running subagent task. Returns true if the task was running
    /// and got cancelled. The task's `wait_subagent` will resolve with
    /// `SubagentResult::Cancelled` once the runner observes the cancellation.
    pub async fn cancel_subagent(&self, task_id: &str) -> bool {
        let tasks = self.subagent_tasks.lock().await;
        if let Some(task) = tasks.get(task_id) {
            task.cancel.cancel();
            true
        } else {
            false
        }
    }

    /// Wait for a background subagent to complete. Returns the structured
    /// result plus the task's linked todo, if any.
    pub async fn wait_subagent(
        &self,
        task_id: &str,
    ) -> Result<(mew_subagents::SubagentResult, Option<usize>), String> {
        let mut tasks = self.subagent_tasks.lock().await;
        let mut task = tasks
            .remove(task_id)
            .ok_or_else(|| format!("unknown subagent task: {}", task_id))?;

        let result_rx = task
            .result_rx
            .take()
            .ok_or_else(|| format!("task {} already awaited", task_id))?;

        drop(tasks);
        Self::persist_subagent_registry(&self.subagent_tasks, &self.subagent_registry_path).await;

        let result = result_rx
            .await
            .map_err(|_| "subagent task cancelled".to_string())?;

        result
            .map(|r| (r, task.todo_id))
            .map_err(|e| format!("subagent error: {}", e))
    }

    /// List running subagent tasks (name, task_id, elapsed_ms, linked todo).
    pub async fn list_subagents(&self) -> Vec<(String, String, i64, Option<usize>)> {
        let tasks = self.subagent_tasks.lock().await;
        let now = chrono::Utc::now().timestamp_millis();
        tasks
            .iter()
            .map(|(id, t)| (t.name.clone(), id.clone(), now - t.started_at, t.todo_id))
            .collect()
    }

    /// Nesting depth of this session (top-level sessions are 0).
    pub(crate) async fn session_depth(&self) -> u32 {
        if let Some(session) = &self.session {
            session.lock().await.depth()
        } else {
            0
        }
    }

    /// Task IDs of all outstanding subagent tasks (running or finished but
    /// not yet collected via `wait_subagent`).
    pub async fn subagent_task_ids(&self) -> Vec<String> {
        let tasks = self.subagent_tasks.lock().await;
        tasks.keys().cloned().collect()
    }

    /// Wait for several subagent tasks and return their results as a JSON
    /// object keyed by task_id: `{"<id>": {"status", "text"}}`. A failed
    /// task does not fail the batch; its per-task status carries it. Tasks
    /// are awaited concurrently so the batch's total latency tracks the
    /// slowest task, not the sum.
    pub(crate) async fn wait_subagents_batch(&self, ids: Vec<String>) -> String {
        let results = futures::future::join_all(ids.into_iter().map(|id| {
            let agent = self.clone();
            async move {
                let (text, ok, _) = format_subagent_result(agent.wait_subagent(&id).await);
                (
                    id,
                    serde_json::json!({
                        "status": if ok { "complete" } else { "failed" },
                        "text": text,
                    }),
                )
            }
        }))
        .await;
        let mut map = serde_json::Map::new();
        for (id, value) in results {
            map.insert(id, value);
        }
        serde_json::Value::Object(map).to_string()
    }

    // -----------------------------------------------------------------
    // Background shell jobs
    // -----------------------------------------------------------------

    /// Launch a shell command in the background. Returns a job_id that can
    /// be used with `shell_job_status`, `shell_job_block`, and
    /// `cancel_shell_job`.
    pub async fn start_shell_job(&self, command: &str, cwd: &std::path::Path) -> String {
        let id = ulid::Ulid::new().to_string();
        let cancel = self.cancel_token.child_token();
        let output = Arc::new(tokio::sync::Mutex::new(String::new()));
        let state = Arc::new(tokio::sync::Mutex::new(ShellJobState::Running));
        let lifecycle = Arc::new(tokio::sync::Mutex::new(()));
        let done = Arc::new(tokio::sync::Notify::new());
        let output_incomplete = Arc::new(AtomicBool::new(false));

        let job = ShellJob {
            id: id.clone(),
            command: command.to_string(),
            started_at: chrono::Utc::now().timestamp_millis(),
            cancel: cancel.clone(),
            output: output.clone(),
            state: state.clone(),
            lifecycle,
            done: done.clone(),
            output_incomplete: output_incomplete.clone(),
        };

        // Spawn the background runner.
        let runner = job.clone();
        let cwd = cwd.to_path_buf();
        let secrets = self.secrets.clone();
        tokio::spawn(async move {
            run_shell_job(&runner, &cwd, &secrets).await;
        });

        self.shell_jobs.lock().await.insert(id.clone(), job);
        id
    }

    /// Get the current state and accumulated output of a shell job.
    pub async fn shell_job_status(&self, job_id: &str) -> Option<(ShellJobState, String)> {
        let (state, output, output_incomplete) = {
            let jobs = self.shell_jobs.lock().await;
            let job = jobs.get(job_id)?;
            (
                job.state.clone(),
                job.output.clone(),
                job.output_incomplete.clone(),
            )
        };
        let state = state.lock().await.clone();
        let mut output = output.lock().await.clone();
        if state.is_terminal() && output_incomplete.load(Ordering::Acquire) {
            output
                .push_str("\n[output incomplete: a reader did not reach EOF after process exit]\n");
        }
        Some((state, output))
    }

    /// Wait for a shell job to reach a terminal state (up to `timeout_secs`).
    /// Returns the final state and full output, or `None` if the job doesn't
    /// exist. If the timeout fires while still running, returns the current
    /// state (Running) and partial output.
    pub async fn shell_job_block(
        &self,
        job_id: &str,
        timeout_secs: u64,
    ) -> Option<(ShellJobState, String)> {
        let (done, state) = {
            let jobs = self.shell_jobs.lock().await;
            let job = jobs.get(job_id)?;
            (job.done.clone(), job.state.clone())
        };
        let notified = done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !state.lock().await.is_terminal() {
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), notified).await;
        }

        // Return whatever state we're in.
        self.shell_job_status(job_id).await
    }

    /// Read up to 64 KiB without copying the growing output buffer. Offsets
    /// are UTF-8 byte positions returned by the preceding read.
    pub async fn shell_job_output(
        &self,
        job_id: &str,
        offset: u64,
    ) -> Result<ShellJobOutput, String> {
        let (state, output, output_incomplete) = {
            let jobs = self.shell_jobs.lock().await;
            let job = jobs
                .get(job_id)
                .ok_or_else(|| format!("unknown job: {job_id}"))?;
            (
                job.state.clone(),
                job.output.clone(),
                job.output_incomplete.clone(),
            )
        };
        let terminal = state.lock().await.is_terminal();
        let output = output.lock().await;
        let start = usize::try_from(offset).map_err(|_| "invalid output offset".to_string())?;
        if start > output.len() || !output.is_char_boundary(start) {
            return Err("invalid output offset".to_string());
        }
        let mut end = start.saturating_add(65_536).min(output.len());
        while !output.is_char_boundary(end) {
            end -= 1;
        }
        Ok(ShellJobOutput {
            output: output[start..end].to_string(),
            next_offset: end as u64,
            done: terminal && end == output.len(),
            incomplete: terminal && output_incomplete.load(Ordering::Acquire),
        })
    }

    /// Cancel a running shell job and wait for it to reach a terminal state.
    /// Returns true if the job existed and was running.
    pub async fn cancel_shell_job(&self, job_id: &str) -> bool {
        let (cancel, done, state, lifecycle) = {
            let jobs = self.shell_jobs.lock().await;
            let Some(job) = jobs.get(job_id) else {
                return false;
            };
            (
                job.cancel.clone(),
                job.done.clone(),
                job.state.clone(),
                job.lifecycle.clone(),
            )
        };
        let notified = done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let lifecycle_guard = lifecycle.lock().await;
        let current = state.lock().await;
        if current.is_terminal() {
            return false;
        }
        cancel.cancel();
        drop(current);
        drop(lifecycle_guard);
        notified.await;
        true
    }
}

/// Background runner for a shell job. Reads stdout/stderr into `output`,
/// updates `state` on exit, and notifies `done`.
async fn run_shell_job(
    job: &ShellJob,
    cwd: &std::path::Path,
    secrets: &std::sync::Arc<mew_tools::SecretSet>,
) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;
    let ShellJob {
        command,
        output,
        state,
        done,
        cancel,
        output_incomplete,
        ..
    } = job;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let lifecycle = &job.lifecycle;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let signal = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child()) {
        Ok(signal) => signal,
        Err(error) => {
            *state.lock().await = ShellJobState::Failed {
                reason: format!("failed to listen for child exit: {error}"),
            };
            done.notify_waiters();
            return;
        }
    };

    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(command);
    cmd.current_dir(cwd);
    mew_tools::secrets::strip_sensitive_env(&mut cmd);
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            *state.lock().await = ShellJobState::Failed {
                reason: format!("spawn failed: {}", e),
            };
            done.notify_waiters();
            return;
        }
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    const MAX_SHELL_JOB_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
    let mut readers = tokio::task::JoinSet::new();
    if let Some(stdout) = stdout {
        let output = output.clone();
        let secrets = secrets.clone();
        let output_incomplete = output_incomplete.clone();
        readers.spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            loop {
                match reader.next_line().await {
                    Ok(Some(line)) => {
                        let (redacted, _) =
                            mew_tools::secrets::redact_secret_words(&line, &secrets);
                        let mut out = output.lock().await;
                        if out.len() >= MAX_SHELL_JOB_OUTPUT_BYTES {
                            if !output_incomplete.swap(true, Ordering::AcqRel) {
                                out.push_str("\n[output truncated at 2 MiB]\n");
                            }
                            continue;
                        }
                        out.push_str(&redacted);
                        out.push('\n');
                    }
                    Ok(None) => return true,
                    Err(_) => return false,
                }
            }
        });
    }
    if let Some(stderr) = stderr {
        let output = output.clone();
        let secrets = secrets.clone();
        let output_incomplete = output_incomplete.clone();
        readers.spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            loop {
                match reader.next_line().await {
                    Ok(Some(line)) => {
                        let (redacted, _) =
                            mew_tools::secrets::redact_secret_words(&line, &secrets);
                        let mut out = output.lock().await;
                        if out.len() >= MAX_SHELL_JOB_OUTPUT_BYTES {
                            if !output_incomplete.swap(true, Ordering::AcqRel) {
                                out.push_str("\n[output truncated at 2 MiB]\n");
                            }
                            continue;
                        }
                        out.push_str(&redacted);
                        out.push('\n');
                    }
                    Ok(None) => return true,
                    Err(_) => return false,
                }
            }
        });
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    finish_shell_job(
        &mut child,
        &mut readers,
        cancel,
        state,
        lifecycle,
        output_incomplete,
        signal,
    )
    .await;

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let final_state = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                #[cfg(unix)]
                let stopped = {
                    use nix::errno::Errno;
                    use nix::sys::signal::{killpg, Signal};
                    use nix::unistd::Pid;

                    let group_result = child.id()
                        .and_then(|id| i32::try_from(id).ok())
                        .ok_or_else(|| "job process id is unavailable".to_string())
                        .and_then(|id| match killpg(Pid::from_raw(id), Signal::SIGKILL) {
                            Ok(()) | Err(Errno::ESRCH) => Ok(()),
                            Err(error) => Err(format!("failed to kill job process group: {error}")),
                        });
                    match group_result {
                        Ok(()) => child.wait().await.map(|_| ()).map_err(|e| format!("wait failed: {e}")),
                        Err(error) => {
                            if child.start_kill().is_ok() {
                                let _ = child.wait().await;
                            }
                            Err(error)
                        }
                    }
                };
                #[cfg(not(unix))]
                let stopped = child.kill().await.map_err(|e| format!("failed to kill job: {e}"));
                match stopped {
                    Ok(()) => ShellJobState::Cancelled,
                    Err(reason) => ShellJobState::Failed { reason },
                }
            }
            status = child.wait() => {
                match status {
                    Ok(s) => ShellJobState::Completed { exit_code: s.code().unwrap_or(-1) },
                    Err(e) => ShellJobState::Failed { reason: format!("wait failed: {}", e) },
                }
            }
        };

        // Descendants can inherit a pipe after the shell exits. Preserve buffered
        // output, but bound that wait so those descendants cannot retain the job.
        let mut complete = true;
        let drained = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while let Some(result) = readers.join_next().await {
                complete &= matches!(result, Ok(true));
            }
        })
        .await
        .is_ok();
        if !drained {
            readers.abort_all();
            while readers.join_next().await.is_some() {}
        }
        output_incomplete.store(!drained || !complete, Ordering::Release);
        *state.lock().await = final_state;
    }

    done.notify_waiters();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn shell_has_exited(pid: u32) -> std::io::Result<bool> {
    loop {
        // WNOWAIT keeps the exited leader unreaped, so its process-group ID
        // cannot be reused while output is draining and cancellation can fire.
        let mut info: nix::libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            nix::libc::waitid(
                nix::libc::P_PID,
                pid as nix::libc::id_t,
                &mut info,
                nix::libc::WEXITED | nix::libc::WNOHANG | nix::libc::WNOWAIT,
            )
        };
        if result == -1 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        return Ok(unsafe { info.si_pid() != 0 });
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct ShellProcessGroupGuard(Option<u32>);

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for ShellProcessGroupGuard {
    fn drop(&mut self) {
        use nix::sys::signal::{kill, killpg, Signal};
        use nix::unistd::Pid;

        if let Some(pid) = self.0 {
            if let Ok(exited) = shell_has_exited(pid) {
                if let Ok(pid) = i32::try_from(pid) {
                    let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
                    if !exited {
                        let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
                    }
                }
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn wait_for_shell_exit(
    pid: u32,
    mut signal: tokio::signal::unix::Signal,
) -> std::io::Result<()> {
    loop {
        if shell_has_exited(pid)? {
            return Ok(());
        }
        if signal.recv().await.is_none() {
            return Err(std::io::Error::other("SIGCHLD listener closed"));
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn finish_shell_job(
    child: &mut tokio::process::Child,
    readers: &mut tokio::task::JoinSet<bool>,
    cancel: &tokio_util::sync::CancellationToken,
    state: &tokio::sync::Mutex<ShellJobState>,
    lifecycle: &tokio::sync::Mutex<()>,
    output_incomplete: &AtomicBool,
    signal: tokio::signal::unix::Signal,
) {
    use nix::errno::Errno;
    use nix::sys::signal::{killpg, Signal};
    use nix::unistd::Pid;

    let Some(pid) = child.id() else {
        output_incomplete.store(true, Ordering::Release);
        *state.lock().await = ShellJobState::Failed {
            reason: "job process id is unavailable".into(),
        };
        return;
    };
    let mut process_group_guard = ShellProcessGroupGuard(Some(pid));
    let mut complete = true;
    let mut cancelled = false;
    let mut failure = None;
    let mut ownership_lost = false;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => cancelled = true,
        result = wait_for_shell_exit(pid, signal) => {
            if let Err(error) = result {
                failure = Some(format!("wait failed: {error}"));
                ownership_lost = true;
                process_group_guard.0 = None;
            }
        }
    }

    let mut drained = false;
    if !cancelled && failure.is_none() {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => cancelled = true,
            result = drain_shell_output(readers, &mut complete) => drained = result,
        }
    }

    // Serialize the final cancellation check with cancel_shell_job so it
    // cannot accept a cancellation after the group has been reaped.
    let _lifecycle_guard = lifecycle.lock().await;
    if failure.is_none() && cancel.is_cancelled() {
        cancelled = true;
    }
    let mut can_wait = !ownership_lost;
    if (cancelled || failure.is_some()) && !ownership_lost {
        // The Child must remain exclusively owned here, as required by Tokio's
        // process handling. Never signal a group if the child is no longer ours.
        match shell_has_exited(pid) {
            Ok(exited) => {
                let group_result = i32::try_from(pid)
                    .map_err(|_| "invalid job process id".to_string())
                    .and_then(|id| match killpg(Pid::from_raw(id), Signal::SIGKILL) {
                        Ok(()) | Err(Errno::ESRCH) => Ok(()),
                        Err(error) => Err(format!("failed to kill job process group: {error}")),
                    });
                if let Err(error) = group_result {
                    failure.get_or_insert(error);
                }
                // The leader can leave its original group while descendants
                // remain in it, so group signalling alone cannot stop it.
                if !exited {
                    if let Err(error) = child.start_kill() {
                        match shell_has_exited(pid) {
                            Ok(true) => {}
                            result => {
                                if result.is_err() {
                                    process_group_guard.0 = None;
                                }
                                can_wait = false;
                                failure
                                    .get_or_insert(format!("failed to kill job process: {error}"));
                            }
                        }
                    }
                }
            }
            Err(error) => {
                // The saved pid may no longer belong to our child.
                process_group_guard.0 = None;
                can_wait = false;
                failure.get_or_insert(format!("could not verify job process: {error}"));
            }
        }
    }

    let status = if can_wait {
        Some(child.wait().await)
    } else {
        None
    };
    if status.is_some() {
        process_group_guard.0 = None;
    }
    if cancelled || failure.is_some() {
        drained = drain_shell_output(readers, &mut complete).await;
    }
    if !drained {
        readers.abort_all();
        while readers.join_next().await.is_some() {}
    }
    let final_state = match (failure, status) {
        (Some(reason), _) => ShellJobState::Failed { reason },
        (None, Some(Err(error))) => ShellJobState::Failed {
            reason: format!("wait failed: {error}"),
        },
        (None, Some(Ok(_))) if cancelled => ShellJobState::Cancelled,
        (None, Some(Ok(status))) => ShellJobState::Completed {
            exit_code: status.code().unwrap_or(-1),
        },
        (None, None) => unreachable!("failed signalling records an error"),
    };
    let incomplete = !drained || !complete;
    output_incomplete.store(incomplete, Ordering::Release);
    *state.lock().await = final_state;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn drain_shell_output(readers: &mut tokio::task::JoinSet<bool>, complete: &mut bool) -> bool {
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while let Some(result) = readers.join_next().await {
            *complete &= matches!(result, Ok(true));
        }
    })
    .await
    .is_ok()
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod shell_job_cleanup_tests {
    #[tokio::test]
    async fn dropping_a_job_kills_its_process_group() {
        use std::os::unix::process::ExitStatusExt;

        let mut command = tokio::process::Command::new("sh");
        command.args(["-c", "exec sleep 5"]).process_group(0);
        let mut child = command.spawn().unwrap();
        let guard = super::ShellProcessGroupGuard(Some(child.id().unwrap()));
        drop(guard);
        let status = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
            .await
            .expect("process group was not killed")
            .unwrap();
        assert_eq!(status.signal(), Some(nix::libc::SIGKILL));
    }
}

/// Build the `<available_skills>` block for the system prompt. **Moved to
/// `mew_prompts::skills::build_xml`.** Kept here as a thin re-export so the
/// existing call site at `rebuild_system()` keeps working.
fn build_skills_xml(skills: &[&mew_skills::Skill]) -> String {
    mew_prompts::skills::build_xml(skills)
}

/// Expand persona and subagent tool-list tag entries into actual tool names.
///
/// Supported tags:
/// - `tag!ALL` — every registered tool
/// - `tag!ALL_MCP` — every `mcp__*` tool
/// - `mcp__<server>` — every tool from the named MCP server (e.g. `mcp__filesystem`)
///
/// Plain tool names (e.g. `read`, `bash`) pass through unchanged. Tag
/// expansion is additive: the result is the union of all expanded tags
/// plus any plain names. Duplicates are deduplicated.
pub(crate) fn expand_tool_tags(
    tools: &[String],
    registry: &HashMap<String, Arc<dyn mew_tools::Tool>>,
) -> Vec<String> {
    let mut result: HashSet<String> = HashSet::new();
    let all_names: Vec<&String> = registry.keys().collect();

    for entry in tools {
        match entry.as_str() {
            "tag!ALL" => {
                for name in &all_names {
                    result.insert((*name).clone());
                }
            }
            "tag!ALL_MCP" => {
                for name in &all_names {
                    if name.starts_with("mcp__") {
                        result.insert((*name).clone());
                    }
                }
            }
            tag if tag.starts_with("mcp__") && tag.matches("__").count() == 1 => {
                // `mcp__<server>` — expand to all tools from that server.
                // Tool names are `mcp__<server>__<tool>`, so match the prefix.
                let prefix = format!("{}__", tag);
                for name in &all_names {
                    if name.starts_with(&prefix) {
                        result.insert((*name).clone());
                    }
                }
            }
            _ => {
                result.insert(entry.clone());
            }
        }
    }

    result.into_iter().collect()
}

/// Map a tool's `Sensitivity` to the label string the classifier prompt
/// expects. Kept here (next to `Agent::classify_permission`) so the
/// classifier call site doesn't have to know about `mew_tools` directly.
fn sensitivity_label(s: mew_tools::Sensitivity) -> &'static str {
    match s {
        mew_tools::Sensitivity::ReadOnly => "ReadOnly",
        mew_tools::Sensitivity::Mutating => "Mutating",
        mew_tools::Sensitivity::Dangerous => "Dangerous",
    }
}

pub(crate) trait ToolInput {
    fn input(&self) -> &serde_json::Value;
}

impl ToolInput for mew_message::ToolCallPart {
    fn input(&self) -> &serde_json::Value {
        match &self.state {
            mew_message::ToolState::Pending(s) => &s.input,
            mew_message::ToolState::Running(s) => &s.input,
            mew_message::ToolState::Completed(s) => &s.input,
            mew_message::ToolState::Error(s) => &s.input,
        }
    }
}

/// Wraps a `ToolRegistration` from a plugin into a `mew_tools::Tool` impl
/// so it can be stored alongside built-in tools in the agent's registry.
/// The `execute` closure is `Fn + Send + Sync` (not async) per the
/// `ToolRegistration` contract, so plugin tools run synchronously on the
/// dispatcher caller's task. Plugins needing async work should spawn their
/// own runtime.
struct PluginTool {
    reg: mew_hooks::ToolRegistration,
    schema: serde_json::Value,
}

impl PluginTool {
    fn new(reg: mew_hooks::ToolRegistration) -> Self {
        let schema = reg.input_schema.clone();
        Self { reg, schema }
    }
}

#[async_trait::async_trait]
impl mew_tools::Tool for PluginTool {
    fn name(&self) -> &str {
        &self.reg.name
    }

    fn description(&self) -> &str {
        &self.reg.description
    }

    fn schema(&self) -> &serde_json::Value {
        &self.schema
    }

    fn sensitivity(&self) -> mew_tools::Sensitivity {
        // Plugin tools default to Mutating: the host can't see what they do
        // under the hood, so treat them like an untrusted write tool.
        mew_tools::Sensitivity::Mutating
    }

    async fn execute(
        &self,
        ctx: mew_tools::ToolCtx,
        input: serde_json::Value,
    ) -> Result<mew_hooks::ToolOutput, mew_tools::ToolError> {
        let meta = mew_hooks::ToolCallMeta {
            session_id: ctx.session_id.to_string(),
            cwd: ctx.cwd.to_string_lossy().into_owned(),
            call_id: ctx.call_id.clone(),
        };
        let result = (self.reg.execute)(input, meta).await;
        Ok(mew_hooks::ToolOutput {
            output: result,
            error: String::new(),
            diff: None,
            metadata: None,
            file_delta: None,
            images: vec![],
        })
    }
}
