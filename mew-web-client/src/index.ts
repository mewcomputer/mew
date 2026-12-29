//! TypeScript client for the mew daemon wire protocol.
//!
//! Speaks `ClientMessage` / `ServerMessage` over WebSocket, mirroring the
//! Rust types in `crates/mew-protocol/src/lib.rs`. Browser-native — uses
//! the standard `WebSocket` API. For Node, pass any WebSocket-compatible
//! implementation via the `socketFactory` option.
//!
//! Example:
//! ```ts
//! import { MewClient } from "@mew/web-client";
//!
//! const client = new MewClient("ws://localhost:9847/");
//! await client.connect();
//! const sessionId = await client.newSession();
//! client.on("provider", (ev) => { /* render streaming text */ });
//! client.on("permission-request", (req, respond) => {
//!   if (confirm(`Allow ${req.tool_name}?`)) respond("allow_once");
//!   else respond("deny");
//! });
//! await client.prompt("Summarize the last commit");
//! ```

// ---------------------------------------------------------------------------
// Wire types — mirror crates/mew-protocol/src/lib.rs exactly. Keep these in
// sync if the Rust types change.
// ---------------------------------------------------------------------------

export interface Attachment {
  path: string;
  mime?: string;
}

export type PermissionDecision = "allow_once" | "allow_session" | "deny";

export interface NewChatDefaults {
  model: string | null;
  provider: string | null;
  persona: string | null;
  thinking_variant: string | null;
  permission_mode: string;
}

export interface PairedDevice {
  id: string;
  name: string;
  node_id: string;
  scope: "observe" | "collaborate" | "control" | null;
  paired_at: number | null;
}

export interface AutomationSettingsInfo {
  auto_title_enabled: boolean;
  auto_summary_enabled: boolean;
}

export interface RemoteAccessInfo {
  supported: boolean;
  enabled: boolean;
  node_id?: string | null;
}

export interface WebSearchProviderInfo {
  id: string;
  configured: boolean;
}

export interface WebSearchInfo {
  enabled: boolean;
  provider: string;
  providers: WebSearchProviderInfo[];
}

export interface RouterTierInfo {
  id: string;
  model: string;
}

export interface RouterInfo {
  provider: string;
  tiers: RouterTierInfo[];
}

export interface PairingInvite {
  request_id: string;
  node_id: string;
  payload: string;
  expires_at: number;
}

export interface DaemonSettings {
  request_id: string | null;
  defaults: NewChatDefaults | null;
  devices: PairedDevice[] | null;
  automation?: AutomationSettingsInfo | null;
  remote?: RemoteAccessInfo | null;
  web_search?: WebSearchInfo | null;
  router?: RouterInfo | null;
}

export type ClientMessage =
  | { type: "remote_hello"; token?: string; device_name: string }
  | { type: "new_session"; cwd: string | null; scratch?: boolean; client_kind: string }
  | { type: "attach_session"; session_id: string; client_kind: string }
  | { type: "load_session_history"; session_id: string; before: number; limit?: number }
  | { type: "load_session_index"; session_id: string }
  | { type: "read_job_output"; session_id: string; job_id: string; request_id: string; offset: number }
  | { type: "read_subagent_history"; session_id: string; child_session_id: string; request_id: string }
  | { type: "guide_subagent"; session_id: string; child_session_id: string; request_id: string; text: string }
  | { type: "read_subagent_message_receipt"; session_id: string; child_session_id: string; request_id: string }
  | { type: "list_sessions" }
  | { type: "delete_session"; session_id: string }
  | { type: "delete_session_confirmed"; session_id: string; request_id: string }
  | { type: "rename_session"; session_id: string; title: string }
  | { type: "set_auto_title"; enabled: boolean }
  | { type: "read_automation_settings" }
  | { type: "migrate_automation_settings"; auto_title_enabled: boolean | null; auto_summary_enabled: boolean | null }
  | { type: "read_daemon_settings"; request_id: string }
  | { type: "save_session_defaults"; session_id: string; request_id: string }
  | { type: "reset_session_defaults"; request_id: string }
  | { type: "revoke_device"; device_id: string; request_id: string }
  | { type: "set_remote_access"; enabled: boolean; request_id: string }
  | {
      type: "set_web_search_settings";
      enabled?: boolean;
      provider?: string;
      request_id: string;
    }
  | {
      type: "set_router_tiers";
      provider: string;
      nano: string;
      micro: string;
      deci: string;
      request_id: string;
    }
  | { type: "create_pairing_invite"; request_id: string; scope?: "observe" | "collaborate" | "control"; ttl_secs?: number }
  | { type: "set_auto_summary"; enabled: boolean }
  | { type: "prompt"; text: string; attachments: Attachment[] }
  | { type: "submit_prompt"; session_id: string; request_id: string; text: string; attachments: Attachment[] }
  | { type: "read_prompt_receipt"; session_id: string; request_id: string }
  | { type: "cancel" }
  | { type: "guide"; text: string }
  | {
      type: "permission_response";
      request_id: string;
      decision: PermissionDecision;
    }
  | { type: "ask_user_response"; request_id: string; answers: string[]; cancelled?: boolean }
  | { type: "goal_response"; request_id: string; accepted: boolean }
  | { type: "slash_command"; command: string }
  | { type: "list_models" }
  | { type: "list_mention_candidates" }
  | { type: "list_plugin_commands" }
  | { type: "execute_plugin_command"; session_id: string; name: string; args: string; request_id: string }
  | { type: "list_plugin_panels" }
  | { type: "read_plugin_panel"; extension: string; panel_id: string; request_id: string }
  | { type: "plugin_panel_action"; extension: string; panel_id: string; session_id: string; request_id: string; payload: unknown }
  | { type: "subscribe_child_session"; session_id: string; child_session_id: string; subscribe: boolean }
  | { type: "prompt_child_session"; session_id: string; child_session_id: string; request_id: string; text: string }
  | { type: "switch_model"; provider: string; model: string }
  | { type: "list_personas" }
  | { type: "switch_persona"; name: string }
  | { type: "set_thinking_variant"; variant: string }
  | { type: "set_permission_mode"; mode: string }
  | { type: "create_group"; name: string; color?: string }
  | {
      type: "update_group";
      group_id: string;
      name?: string;
      color?: string | null;
      order?: number;
    }
  | { type: "delete_group"; group_id: string }
  | {
      type: "assign_session_group";
      session_id: string;
      group_id?: string | null;
      position?: number;
    }
  | { type: "archive_session"; session_id: string; archived: boolean }
  | { type: "pin_session"; session_id: string; pinned: boolean }
  | { type: "regenerate_title"; session_id: string }
  | { type: "list_dir"; session_id: string; path?: string; scoped_errors?: boolean }
  | {
      type: "read_file_preview";
      session_id: string;
      path: string;
      max_bytes?: number;
      scoped_errors?: boolean;
    }
  | ({ type: "update_todo"; session_id: string; request_id: string } & TodoEdit)
  | { type: "git_status"; session_id: string; scoped_errors?: boolean }
  | { type: "read_session_file_diff"; session_id: string; request_id: string; path: string }
  | { type: "watch_workspace"; session_id: string; enabled: boolean }
  | { type: "open_path"; session_id: string; path: string }
  | { type: "unflag_file"; session_id: string; path: string }
  | { type: "ping" }
  | { type: "list_projects" }
  | { type: "list_filesystem_dir"; path?: string }
  | { type: "register_browser_page"; session_id: string; page_instance: string; cdp_endpoint: string; target_id: string; focus_url?: string }
  | { type: "unregister_browser_page"; session_id: string; page_instance: string }
  | { type: "browser_open"; url: string; tab_id?: string }
  | { type: "browser_snapshot"; tab_id?: string }
  | { type: "browser_screenshot"; annotate: boolean; tab_id?: string }
  | { type: "browser_click"; selector: string; tab_id?: string }
  | { type: "browser_fill"; selector: string; text: string; tab_id?: string }
  | { type: "browser_press"; key: string; tab_id?: string }
  | { type: "browser_close"; tab_id?: string }
  | { type: "upload_attachment"; request_id: string; mime: string; filename?: string; data_base64: string }
  | { type: "get_attachment"; request_id: string; id: string }
  | { type: "enqueue_message"; session_id: string; request_id: string; text: string; attachments: Attachment[]; mode: QueueMode }
  | { type: "update_queued_message"; session_id: string; id: string; text?: string; mode?: QueueMode }
  | { type: "remove_queued_message"; session_id: string; id: string }
  | { type: "terminal_open"; rows: number; cols: number; pixel_width?: number; pixel_height?: number; cwd?: string }
  | { type: "terminal_input"; terminal_id: string; bytes?: number[]; data_base64?: string }
  | { type: "terminal_resize"; terminal_id: string; rows: number; cols: number; pixel_width?: number; pixel_height?: number }
  | { type: "terminal_close"; terminal_id: string }
  | { type: "terminal_list" }
  | { type: "terminal_attach"; terminal_id: string; rows?: number; cols?: number; pixel_width?: number; pixel_height?: number }
  | { type: "terminal_detach"; terminal_id: string };

export interface TerminalInfo {
  terminal_id: string;
  cwd: string;
  rows: number;
  cols: number;
  alive: boolean;
  exit_status?: string | null;
}

function encodeTerminalBytesBase64(bytes: Uint8Array): string {
  const chunkSize = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
}

function decodeTerminalBytesBase64(encoded: string): number[] {
  const binary = atob(encoded);
  const out = new Array<number>(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

export type QueueMode = "follow_up" | "steer";

export interface QueuedMessageWire {
  id: string;
  text: string;
  attachments?: Attachment[];
  mode: QueueMode;
  created_at: number;
}

// Provider events — see mew_message::ProviderEventWire.
export type ProviderEventWire =
  | { type: "part_start"; part: Part }
  | { type: "part_delta"; part_id: string; field: string; delta: string }
  | { type: "part_end"; part_id: string }
  | {
      type: "message_end";
      finish: string;
      usage: {
        input: number;
        output: number;
        reasoning: number;
        cache_read: number;
        cache_write: number;
      };
      cost: number;
      manifest?: TurnManifest | null;
    }
  | {
      type: "retry_wait";
      attempt: number;
      max_attempts: number;
      delay_secs: number;
      reason: string;
    }
  | { type: "error"; error: MessageError };

export type Part = PartBase & (
  | { type: "text"; text: string; synthetic?: boolean }
  | { type: "reasoning"; text: string; signature?: string }
  | {
      type: "tool_call";
      tool_name: string;
      call_id: string;
      state: ToolState;
    }
  | { type: "tool_result"; call_id: string; output?: string }
  | {
      type: "file";
      mime: string;
      filename?: string;
      url: string;
    }
  | {
      type: "artifact";
      artifact_id: string;
      title: string;
      url: string;
      mode: "panel" | "inline";
      height?: number;
      source_path?: string;
      version?: number;
    }
  | {
      type: "compaction";
      auto: boolean;
      overflow: boolean;
      summary?: string;
      removed_count?: number;
    });

export interface PartBase {
  id: string;
  message_id: string;
  session_id: string;
}

export type ToolState =
  | {
      status: "pending";
      input: unknown;
      time: { start: number; end: number | null };
    }
  | {
      status: "running";
      input: unknown;
      output: string;
      time: { start: number; end: number | null };
    }
  | {
      status: "completed";
      input: unknown;
      output: string;
      images?: Array<{ mime: string; data: string }>;
      time: { start: number; end: number | null };
    }
  | {
      status: "error";
      input: unknown;
      error: string;
      time: { start: number; end: number | null };
    };

export type ErrorKind =
  | "provider_auth"
  | "rate_limit"
  | "invalid_request"
  | "tool_exec"
  | "tool_timeout"
  | "mcp_transport"
  | "network"
  | "unknown";

export interface MessageError {
  kind: ErrorKind;
  message: string;
}

export interface SubagentQuestionSource {
  parent_call_id: string;
  child_session_id: string;
  name: string;
  display_name: string | null;
}

export interface SubagentActivity {
  task_id: string;
  child_session_id: string | null;
  name: string;
  display_name: string | null;
  status: string;
  tool_name: string | null;
}

export interface JobActivity {
  job_id: string;
  command: string;
  state: string;
}

export interface JobOutput {
  session_id: string;
  job_id: string;
  request_id: string;
  offset: number;
  next_offset: number;
  output: string;
  done: boolean;
  incomplete: boolean;
}

export interface JobOutputError {
  session_id: string;
  job_id: string;
  request_id: string;
  message: string;
}

export interface SessionActivitySnapshot {
  session_id: string;
  subagents: SubagentActivity[];
  jobs: JobActivity[];
}

export interface QuestionOption {
  label: string;
  description: string;
}

export interface Question {
  prompt: string;
  options: QuestionOption[];
}

export interface TodoEdit {
  todo_id: number;
  expected_content: string;
  expected_status: string;
  content: string;
  status: string;
}

export interface Todo {
  id: number;
  content: string;
  status: string;
  depends_on: number[];
}

export type SubagentOutcome =
  | { type: "completed" }
  | { type: "cancelled" }
  | { type: "failed"; reason: string };

/** Rust `SubagentOutcome` serializes externally tagged (`"completed"`, `"cancelled"`, `{ failed: { reason } }`). */
export type SubagentOutcomeWire =
  | SubagentOutcome
  | "completed"
  | "cancelled"
  | { failed: { reason: string } };

export function normalizeSubagentOutcome(raw: unknown): SubagentOutcome {
  if (raw === "completed") return { type: "completed" };
  if (raw === "cancelled") return { type: "cancelled" };
  if (raw && typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    if (obj.type === "completed") return { type: "completed" };
    if (obj.type === "cancelled") return { type: "cancelled" };
    if (obj.type === "failed") {
      return { type: "failed", reason: typeof obj.reason === "string" ? obj.reason : "Subagent failed." };
    }
    if (obj.failed && typeof obj.failed === "object") {
      const reason = (obj.failed as Record<string, unknown>).reason;
      return { type: "failed", reason: typeof reason === "string" ? reason : "Subagent failed." };
    }
  }
  return { type: "failed", reason: "Unknown subagent outcome." };
}

// ---------------------------------------------------------------------------
// Session & model management types
// ---------------------------------------------------------------------------

/** A skill or subagent definition offered by the inline @ picker. */
export interface MentionCandidate {
  name: string;
  description: string;
}

/** A dynamically registered plugin slash command. */
export interface PluginSlashCommand {
  name: string;
  description: string;
}

/** A sandboxed HTML UI panel provided by an extension. */
export interface PluginPanelInfo {
  extension: string;
  panel_id: string;
  title: string;
  /** Optional sanitized inline SVG string rendered as a CSS mask icon. */
  icon_svg?: string;
  /** Optional semantic color token or `#RRGGBB` hex string. */
  color?: string;
}

/** Info about a single available model, returned by `list_models`. */
export interface ModelInfo {
  /** Fully-qualified ID: "provider/model" (e.g. "deepseek/deepseek-v4-flash"). */
  id: string;
  /** Provider ID (e.g. "deepseek"). */
  provider: string;
  /** Model ID within the provider (e.g. "deepseek-v4-flash"). */
  model: string;
  /** Catalog-provided display name; absent for unnamed models and older daemons. */
  display_name?: string;
  /** Human-readable description for the picker UI. */
  description?: string;
  /** Available thinking/reasoning variants for this model. */
  thinking_variants?: ThinkingVariantInfo[];
  /** Numeric thinking-budget range, when the model accepts a
   *  `thinking_budget` token cap (e.g. Qwen3.8-max). Absent when the model
   *  has no configurable budget. */
  thinking_budget?: ThinkingBudgetInfo | null;
  /** True when thinking is always on for this model and cannot be disabled
   *  (e.g. MiniMax M4 / M3.1-Flash). UIs omit the "Off" option. */
  thinking_always_on?: boolean;
  /** Maximum context window in tokens, if known from the catalog. */
  context_window?: number;
}

/** Info about an available persona, returned by `list_personas`. */
export interface PersonaInfo {
  /** Persona name (unique identifier). */
  name: string;
  /** Human-readable description. */
  description: string;
  /** Optional color token for UI display. */
  color?: string;
  /** Whether this persona is currently active. */
  active: boolean;
}

/** A named thinking/reasoning variant (e.g. "high", "max", "thinking"). */
export interface ThinkingVariantInfo {
  name: string;
}

/** Numeric thinking-budget range for models that accept a `thinking_budget`
 *  token cap. Budget selection rides `setThinkingVariant` as the string
 *  convention `"budget:<n>"` (clamped/snapped to `min..=max` by `step` by
 *  the daemon); see `setThinkingBudget`. */
export interface ThinkingBudgetInfo {
  min: number;
  max: number;
  step: number;
  default: number;
  /** Canonical budget (in tokens) for each named effort variant, so UIs can
   *  seed a slider position from the active effort level. */
  by_effort: [string, number][];
}

/** Session lifecycle state. */
export type SessionState = "active" | "idle" | "running";

/** Cumulative diff stats for a session. */
export interface ChangeStats {
  added: number;
  removed: number;
  files: string[];
}

/** Wire-format usage stats for a session. */
export interface SessionUsageWire {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost: number;
  turns: number;
}

/** Alert kind for cross-session notifications. */
export type AlertKind = "turn_complete" | "turn_failed" | "permission_needed" | "input_needed";

/** Wire-format info about a flagged file. */
export interface FlaggedFileWire {
  path: string;
  reason?: string;
}

/** A known project directory, returned by `list_projects`. */
export interface ProjectInfo {
  /** Absolute path to the project directory. */
  path: string;
  /** Human-friendly display name (last path component). */
  display_name: string;
  /** Number of sessions in this project. */
  session_count: number;
  /** Timestamp of the last activity (epoch seconds). */
  last_used_at: number | null;
  /** Whether this workspace is pinned in the daemon-owned sidebar order. */
  pinned?: boolean;
}

/** Metadata returned by `list_sessions` for one session. */
export interface SessionInfo {
  session_id: string;
  state: SessionState;
  model?: string;
  provider?: string;
  created_at: number;
  last_message_at?: number;
  /** Persisted title (generated from the first prompt or renamed by the user).
   *  This is the title slot; `summary` is a longer recap, not a substitute. */
  title?: string;
  summary?: string;
  client_count: number;
  cwd?: string;
  workspace_path?: string;
  scratch?: boolean;
  last_turn_failed?: boolean;
  archived?: boolean;
  pinned?: boolean;
  group_id?: string;
  change_stats?: ChangeStats;
  usage?: SessionUsageWire;
  /** Current context occupancy (latest request's prompt size), if known. */
  context_tokens?: number;
  pending_permissions?: number;
  pending_questions?: number;
  /** First user message text (truncated), used as a display title fallback. */
  first_message?: string;
  /** Latest non-empty user or assistant message text (truncated), used as a preview fallback when no summary exists. */
  last_message?: string;
}

/** A session group. */
export interface GroupInfo {
  id: string;
  name: string;
  color?: string;
  order: number;
}

/** One entry in a directory listing. */
export interface DirEntry {
  name: string;
  is_dir: boolean;
  size?: number;
}

/** Git file status. */
export type GitFileStatus = "added" | "modified" | "deleted" | "renamed" | "untracked";

/** One entry in a git status result. */
export interface WorkspaceDiffLine {
  kind: "Context" | "Addition" | "Deletion";
  old_line: number | null;
  new_line: number | null;
  text: string;
  ending?: "Lf" | "CrLf" | "None";
}

export interface WorkspaceFileDiff {
  path: string;
  old_path: string | null;
  layer?: "Staged" | "Unstaged";
  patch?: string;
  status: "Added" | "Modified" | "Deleted" | "Renamed" | "Unchanged" | "Binary";
  hunks: { old_start: number; old_count: number; new_start: number; new_count: number; lines: WorkspaceDiffLine[] }[];
  added: number;
  removed: number;
}

export interface GitEntry {
  path: string;
  status: GitFileStatus;
}

/** A message role. */
export type Role = "user" | "assistant" | "system";

/** Timestamp metadata for a message. */
export interface Time {
  created: number;
  completed?: number;
}

/** A complete message, as returned in `session_history`. */
export interface Message {
  id: string;
  session_id: string;
  role: Role;
  parts: Part[];
  time: Time;
  assistant?: AssistantMeta | null;
}

/** Provider/model metadata for an assistant message. */
export interface AssistantMeta {
  provider_id: string;
  model_id: string;
  cost: number;
  tokens: Tokens;
  finish?: string | null;
  error?: MessageError | null;
  manifest?: TurnManifest | null;
  nested_tool_calls?: NestedToolCall[];
}

export interface NestedToolCall {
  parent_call_id: string;
  call_id: string;
  tool_name: string;
  input: unknown;
  status: "running" | "completed" | "error";
  error?: string;
  output_bytes?: number;
}

/** Token usage breakdown. */
export interface Tokens {
  input: number;
  output: number;
  reasoning: number;
  cache_read: number;
  cache_write: number;
}

/** Per-turn context window manifest. Captured at prompt assembly time. */
export interface TurnManifest {
  model: string;
  context_window: number;
  input_tokens?: number;
  output_tokens?: number;
  cache_read_tokens?: number;
  cache_write_tokens?: number;
  reasoning_tokens?: number;
  segments: Segment[];
}

/** A segment of the assembled prompt (system, tools, history, etc.). */
export interface Segment {
  label: string;
  kind: string;
  source_id?: string | null;
  tokens: number;
  tokens_scaled: number;
  children: Segment[];
}

type SessionOperationFailed = {
  type: "session_operation_failed";
  operation: "create" | "attach";
  session_id: string | null;
  message: string;
};

type PromptReceipt = {
  type: "prompt_receipt";
  session_id: string;
  request_id: string;
  status: "accepted" | "rejected" | "unknown";
  message?: string;
};

export type SubagentMessageReceipt = {
  type: "subagent_message_receipt";
  session_id: string;
  child_session_id: string;
  request_id: string;
  status: PromptReceipt["status"];
  message?: string;
};

type SessionDeletionResult = {
  type: "session_deletion_result";
  session_id: string;
  request_id: string;
  error?: string | null;
};

export interface SessionHistoryPage {
  session_id: string;
  messages: Message[];
  next_cursor?: number;
  replace: boolean;
}

/** One turn's summary for the conversation minimap, sent in `session_index`. */
export interface TurnSummary {
  /** First message id of the turn — the stable key for ticks and bookmarks. */
  id: string;
  /** Zero-based ordinal of the turn within the session. */
  index: number;
  /** Messages in the turn, for proportional tick spacing. */
  message_count: number;
  /** First 300 characters of the user prompt. */
  prompt: string;
  /** First 300 characters of the assistant reply. */
  reply: string;
}

export type ServerMessage =
  | { type: "automation_settings"; auto_title_enabled: boolean; auto_summary_enabled: boolean; initialized?: boolean }
  | { type: "auto_summary_changed"; enabled: boolean }
  | ({ type: "daemon_settings" } & DaemonSettings)
  | ({ type: "pairing_invite" } & PairingInvite)
  | { type: "daemon_settings_failed"; request_id: string; message: string }
  | { type: "remote_ready"; scope: "observe" | "collaborate" | "control" }
  | { type: "session_ready"; session_id: string; cwd?: string; scratch?: boolean; model?: string; provider?: string; permission_mode?: string }
  | SessionOperationFailed
  | PromptReceipt
  | SubagentMessageReceipt
  | SessionDeletionResult
  | { type: "error"; message: string }
  | { type: "provider"; event: ProviderEventWire }
  | { type: "user_message"; text: string; request_id?: string; steered?: boolean }
  | { type: "tool_start"; call_id: string }
  | { type: "tool_end"; call_id: string; success: boolean }
  | { type: "nested_tool_start"; parent_call_id: string; call_id: string; tool_name: string; input: unknown }
  | { type: "nested_tool_end"; parent_call_id: string; call_id: string; success: boolean; error?: string; output_bytes?: number }
  | { type: "part_updated"; part_id: string; part: Part }
  | { type: "tool_progress"; call_id: string; chunk: string }
  | { type: "error_event"; message: string }
  | {
      type: "permission_request";
      request_id: string;
      tool_name: string;
      input: Record<string, unknown>;
    }
  | { type: "workspace_permission_request"; request_id: string; path: string }
  | {
      type: "ask_user_request";
      subagent?: SubagentQuestionSource;
      request_id: string;
      call_id: string;
      questions: Question[];
    }
  | { type: "goal_proposed"; request_id: string; call_id: string; objective: string }
  | {
      type: "subagent_start";
      parent_call_id: string;
      name: string;
      child_session_id: string;
      display_name: string | null;
    }
  | {
      type: "subagent_status";
      parent_call_id: string;
      tool_name: string;
      message: string;
    }
  | {
      type: "subagent_end";
      parent_call_id: string;
      child_session_id: string;
      outcome: SubagentOutcomeWire;
      manifests?: TurnManifest[];
    }
  | {
      type: "subagent_permission_request";
      request_id: string;
      parent_call_id: string;
      tool_name: string;
      input: Record<string, unknown>;
    }
  | { type: "todos_updated"; todos: Todo[] }
  | { type: "todo_updated"; session_id: string; request_id: string; todos: Todo[] }
  | { type: "todo_update_error"; session_id: string; request_id: string; message: string }
  | { type: "job_update"; job_id: string; command: string; state: string }
  | ({ type: "session_activity_snapshot" } & SessionActivitySnapshot)
  | { type: "slash_result"; text: string }
  | { type: "request_resolved"; request_id: string }
  | { type: "session_cleared" }
  | { type: "session_list"; sessions: SessionInfo[] }
  | { type: "session_history"; messages: Message[] }
  | { type: "session_index"; session_id: string; turns: TurnSummary[] }
  | ({ type: "job_output" } & JobOutput)
  | ({ type: "job_output_error" } & JobOutputError)
  | { type: "subagent_history"; session_id: string; child_session_id: string; request_id: string; messages: Message[]; error: string | null }
  | ({ type: "session_history_page" } & SessionHistoryPage)
  | { type: "model_list"; models: ModelInfo[] }
  | { type: "mention_candidates"; skills: MentionCandidate[]; subagents: MentionCandidate[] }
  | { type: "plugin_commands"; commands: PluginSlashCommand[] }
  | { type: "plugin_command_result"; session_id: string; request_id: string; output?: string; error?: string }
  | { type: "plugin_panels"; panels: PluginPanelInfo[] }
  | { type: "plugin_panel_content"; extension: string; panel_id: string; request_id: string; html?: string; error?: string }
  | { type: "plugin_panel_action_result"; extension: string; panel_id: string; request_id: string; result?: unknown; error?: string }
  | { type: "plugin_panel_event"; extension: string; panel_id: string; session_id?: string; payload: unknown }
  | { type: "plugin_panel_open"; extension: string; panel_id: string; session_id?: string; title?: string }
  | { type: "plugin_panel_status"; extension: string; panel_id: string; session_id?: string; status: string; badge?: string }
  | { type: "child_session_stream"; session_id: string; child_session_id: string; event: ProviderEventWire }
  | { type: "model_switched"; provider: string; model: string }
  | { type: "persona_list"; personas: PersonaInfo[] }
  | { type: "persona_switched"; name: string }
  | { type: "thinking_variant_changed"; variant?: string }
  | { type: "permission_mode_changed"; mode: string }
  | { type: "client_attached"; client_id: number; client_kind: string }
  | { type: "client_detached"; client_id: number }
  | { type: "session_title_changed"; session_id: string; title: string }
  | { type: "session_summary_changed"; session_id: string; summary: string }
  | { type: "session_activity_changed"; session_id: string; activity: SessionState; cancelled?: boolean }
  | {
      type: "session_stats_changed";
      session_id: string;
      added: number;
      removed: number;
      files_changed: number;
    }
  | { type: "group_list"; groups: GroupInfo[] }
  | { type: "groups_changed"; groups: GroupInfo[] }
  | { type: "dir_listing"; session_id?: string; path: string; entries: DirEntry[] }
  | { type: "dir_listing_error"; session_id: string; path: string; error: string }
  | { type: "filesystem_dir_listing"; path: string; entries: DirEntry[] }
  | {
      type: "file_preview";
      session_id?: string;
      path: string;
      content: string;
      truncated: boolean;
      language?: string;
    }
  | { type: "file_preview_error"; session_id: string; path: string; error: string }
  | { type: "git_status_result"; session_id?: string; entries: GitEntry[] }
  | { type: "git_status_error"; session_id: string; error: string }
  | { type: "session_diff"; session_id: string; request_id: string; files: WorkspaceFileDiff[] }
  | { type: "session_diff_error"; session_id: string; request_id: string; message: string }
  | { type: "fs_changed"; session_id?: string; paths: string[] }
  | {
      type: "session_usage_changed";
      session_id: string;
      usage: SessionUsageWire;
      context_tokens?: number | null;
    }
  | {
      type: "session_alert";
      session_id: string;
      title: string;
      kind: AlertKind;
      detail?: string;
    }
  | { type: "flagged_files_changed"; session_id: string; files: FlaggedFileWire[] }
  | {
      type: "session_meta_changed";
      session_id: string;
      archived: boolean;
      pinned: boolean;
      group_id?: string;
    }
  | {
      type: "session_attention_changed";
      session_id: string;
      pending_permissions: number;
      pending_questions: number;
    }
  | { type: "pong"; version: string; protocol_version?: number; browser_focus_preflight?: boolean; scoped_session_failures?: boolean }
  | { type: "project_list"; projects: ProjectInfo[] }
  | { type: "browser_page_registration"; session_id: string; page_instance: string; error: string | null }
  | { type: "browser_snapshot"; snapshot: string; url: string; title: string; tab_id?: string }
  | { type: "browser_screenshot"; data: string; url: string; tab_id?: string }
  | { type: "browser_state"; open: boolean; url?: string; title?: string; tab_id?: string }
  | { type: "browser_error"; message: string; tab_id?: string }
  | { type: "attachment_uploaded"; request_id: string; id: string; url: string; mime: string; size: number }
  | { type: "attachment_data"; request_id: string; id: string; data_base64: string; size: number }
  | {
      type: "file_bytes";
      request_id: string;
      session_id: string;
      path: string;
      mime: string;
      data_base64: string;
      size: number;
      error?: string;
    }
  | {
      type: "artifact_file";
      request_id: string;
      mime: string;
      data_base64: string;
      error?: string;
    }
  | { type: "session_queue_changed"; session_id: string; items: QueuedMessageWire[] }
  | { type: "session_compacting"; session_id: string; active: boolean; removed?: number; summary?: string }
  | { type: "terminal_opened"; terminal_id: string; cwd?: string | null; rows?: number; cols?: number }
  | { type: "terminal_output"; terminal_id: string; bytes?: number[]; data_base64?: string | null }
  | { type: "terminal_list"; terminals: TerminalInfo[] }
  | { type: "terminal_exited"; terminal_id: string; status: string }
  | { type: "terminal_error"; terminal_id?: string | null; message: string };

// ---------------------------------------------------------------------------
// Minimal WebSocket interface — lets Node users pass `ws` while browsers
// pass the native WebSocket.
// ---------------------------------------------------------------------------

export interface MewWebSocket {
  send(data: string): void;
  close(code?: number, reason?: string): void;
  addEventListener(type: "open", listener: () => void): void;
  addEventListener(
    type: "close",
    listener: (ev: { code: number; reason: string }) => void,
  ): void;
  addEventListener(type: "error", listener: (ev: unknown) => void): void;
  addEventListener(
    type: "message",
    listener: (ev: { data: string }) => void,
  ): void;
  removeEventListener(
    type: string,
    listener: (...args: unknown[]) => void,
  ): void;
}

export type SocketFactory = (url: string) => MewWebSocket;

const defaultSocketFactory: SocketFactory = (url) => {
  if (typeof WebSocket === "undefined") {
    throw new Error(
      "No WebSocket implementation available. In Node, pass `socketFactory` using the `ws` package.",
    );
  }
  return new WebSocket(url) as unknown as MewWebSocket;
};

// ---------------------------------------------------------------------------
// Event handlers
// ---------------------------------------------------------------------------

export interface MewClientEvents {
  "automation-settings": (data: { auto_title_enabled: boolean; auto_summary_enabled: boolean; initialized?: boolean }) => void;
  "auto-summary-changed": (data: { enabled: boolean }) => void;
  "daemon-settings": (data: DaemonSettings) => void;
  "pairing-invite": (data: PairingInvite) => void;
  "daemon-settings-failed": (data: { request_id: string; message: string }) => void;
  open: () => void;
  close: (code: number, reason: string) => void;
  error: (err: unknown) => void;

  "session-ready": (data: {
    session_id: string;
    cwd?: string;
    scratch?: boolean;
    model?: string;
    provider?: string;
    permission_mode?: string;
  }) => void;
  "session-command-state": () => void;
  "session-operation-failed": (data: SessionOperationFailed) => void;
  "prompt-receipt": (data: PromptReceipt) => void;
  "session-deletion-result": (data: SessionDeletionResult) => void;
  provider: (ev: ProviderEventWire) => void;
  "user-message": (data: { text: string; request_id?: string; steered?: boolean }) => void;
  "tool-start": (data: { call_id: string }) => void;
  "tool-end": (data: { call_id: string; success: boolean }) => void;
  "nested-tool-start": (data: { parent_call_id: string; call_id: string; tool_name: string; input: unknown }) => void;
  "nested-tool-end": (data: { parent_call_id: string; call_id: string; success: boolean; error?: string; output_bytes?: number }) => void;
  "part-updated": (data: { part_id: string; part: Part }) => void;
  "tool-progress": (data: { call_id: string; chunk: string }) => void;

  "permission-request": (
    data: {
      request_id: string;
      tool_name: string;
      input: Record<string, unknown>;
      parent_call_id?: string;
    },
    respond: (decision: PermissionDecision) => void,
  ) => void;
  "workspace-permission-request": (
    data: { request_id: string; path: string },
    respond: (decision: PermissionDecision) => void,
  ) => void;
  "ask-user-request": (data: {
    subagent?: SubagentQuestionSource;
    request_id: string;
    call_id: string;
    questions: Question[];
  }) => void;
  "goal-proposed": (data: { request_id: string; call_id: string; objective: string }) => void;

  "subagent-start": (data: {
    parent_call_id: string;
    name: string;
    child_session_id: string;
    display_name: string | null;
  }) => void;
  "subagent-status": (data: {
    parent_call_id: string;
    tool_name: string;
    message: string;
  }) => void;
  "subagent-end": (data: {
    parent_call_id: string;
    child_session_id: string;
    outcome: SubagentOutcome;
    manifests?: TurnManifest[];
  }) => void;
  "todo-updated": (data: { session_id: string; request_id: string; todos: Todo[] }) => void;
  "todo-update-error": (data: { session_id: string; request_id: string; message: string }) => void;
  "todos-updated": (data: { todos: Todo[] }) => void;
  "job-update": (data: {
    job_id: string;
    command: string;
    state: string;
  }) => void;
  "session-activity-snapshot": (data: SessionActivitySnapshot) => void;
  "slash-result": (data: { text: string }) => void;
  "request-resolved": (data: { request_id: string }) => void;
  "session-cleared": () => void;
  "session-list": (data: { sessions: SessionInfo[] }) => void;
  "session-history": (data: { messages: Message[] }) => void;
  "session-history-page": (page: SessionHistoryPage) => void;
  "session-index": (data: { session_id: string; turns: TurnSummary[] }) => void;
  "job-output": (data: JobOutput) => void;
  "job-output-error": (data: JobOutputError) => void;
  "subagent-history": (data: { session_id: string; child_session_id: string; request_id: string; messages: Message[]; error: string | null }) => void;
  "subagent-message-receipt": (receipt: SubagentMessageReceipt) => void;
  "model-list": (data: { models: ModelInfo[] }) => void;
  "mention-candidates": (data: { skills: MentionCandidate[]; subagents: MentionCandidate[] }) => void;
  "plugin-commands": (data: { commands: PluginSlashCommand[] }) => void;
  "plugin-command-result": (data: { session_id: string; request_id: string; output: string | null; error: string | null }) => void;
  "plugin-panels": (data: { panels: PluginPanelInfo[] }) => void;
  "plugin-panel-content": (data: { extension: string; panel_id: string; request_id: string; html: string | null; error: string | null }) => void;
  "plugin-panel-action-result": (data: { extension: string; panel_id: string; request_id: string; result: unknown; error: string | null }) => void;
  "plugin-panel-event": (data: { extension: string; panel_id: string; session_id: string | null; payload: unknown }) => void;
  "plugin-panel-open": (data: { extension: string; panel_id: string; session_id: string | null; title: string | null }) => void;
  "plugin-panel-status": (data: { extension: string; panel_id: string; session_id: string | null; status: string; badge: string | null }) => void;
  "child-session-stream": (data: { session_id: string; child_session_id: string; event: ProviderEventWire }) => void;
  "model-switched": (data: { provider: string; model: string }) => void;
  "persona-list": (data: { personas: PersonaInfo[] }) => void;
  "persona-switched": (data: { name: string }) => void;
  "thinking-variant-changed": (data: { variant: string | null }) => void;
  "permission-mode-changed": (data: { mode: string }) => void;
  "client-attached": (data: { client_id: number; client_kind: string }) => void;
  "client-detached": (data: { client_id: number }) => void;
  "session-title-changed": (data: { session_id: string; title: string }) => void;
  "session-summary-changed": (data: { session_id: string; summary: string }) => void;
  "session-activity-changed": (data: { session_id: string; activity: SessionState; cancelled?: boolean }) => void;
  "session-stats-changed": (data: {
    session_id: string;
    added: number;
    removed: number;
    files_changed: number;
  }) => void;
  "group-list": (data: { groups: GroupInfo[] }) => void;
  "groups-changed": (data: { groups: GroupInfo[] }) => void;
  "dir-listing": (data: { session_id?: string; path: string; entries: DirEntry[]; error?: string }) => void;
  "filesystem-dir-listing": (data: { path: string; entries: DirEntry[] }) => void;
  "file-preview": (data: {
    session_id?: string;
    path: string;
    content: string;
    truncated: boolean;
    language?: string;
    error?: string;
  }) => void;
  "session-diff": (data: { session_id: string; request_id: string; files: WorkspaceFileDiff[] }) => void;
  "session-diff-error": (data: { session_id: string; request_id: string; message: string }) => void;
  "git-status-result": (data: { session_id?: string; entries: GitEntry[]; error?: string }) => void;
  "fs-changed": (data: { session_id?: string; paths: string[] }) => void;
  "session-usage-changed": (data: {
    session_id: string;
    usage: SessionUsageWire;
    context_tokens?: number | null;
  }) => void;
  "session-alert": (data: {
    session_id: string;
    title: string;
    kind: AlertKind;
    detail?: string;
  }) => void;
  "flagged-files-changed": (data: { session_id: string; files: FlaggedFileWire[] }) => void;
  "session-meta-changed": (data: {
    session_id: string;
    archived: boolean;
    pinned: boolean;
    group_id?: string;
  }) => void;
  "session-attention-changed": (data: {
    session_id: string;
    pending_permissions: number;
    pending_questions: number;
  }) => void;

  errorMessage: (data: { message: string }) => void;
  errorEvent: (data: { message: string }) => void;
  pong: (data: { version: string; protocol_version: number; browser_focus_preflight: boolean }) => void;
  "project-list": (data: { projects: ProjectInfo[] }) => void;
  "browser-page-registration": (data: { session_id: string; page_instance: string; error: string | null }) => void;
  "browser-snapshot": (data: { snapshot: string; url: string; title: string; tabId?: string }) => void;
  "browser-screenshot": (data: { data: string; url: string; tabId?: string }) => void;
  "browser-state": (data: { open: boolean; url?: string; title?: string; tabId?: string }) => void;
  "browser-error": (data: { message: string; tabId?: string }) => void;
  "attachment-uploaded": (data: { request_id: string; id: string; url: string; mime: string; size: number }) => void;
  "attachment-data": (data: { request_id: string; id: string; data_base64: string; size: number }) => void;
  "file-bytes": (data: {
    request_id: string;
    session_id: string;
    path: string;
    mime: string;
    data_base64: string;
    size: number;
    error?: string;
  }) => void;
  "artifact-file": (data: {
    request_id: string;
    mime: string;
    data_base64: string;
    error?: string;
  }) => void;
  "session-queue-changed": (data: { session_id: string; items: QueuedMessageWire[] }) => void;
  "session-compacting": (data: { session_id: string; active: boolean; removed?: number; summary?: string }) => void;
  "remote-ready": (data: { scope: "observe" | "collaborate" | "control" }) => void;
  "terminal-opened": (data: { terminal_id: string; cwd?: string | null; rows?: number; cols?: number }) => void;
  "terminal-output": (data: { terminal_id: string; bytes: number[] }) => void;
  "terminal-list": (data: { terminals: TerminalInfo[] }) => void;
  "terminal-exited": (data: { terminal_id: string; status: string }) => void;
  "terminal-error": (data: { terminal_id: string | null; message: string }) => void;
}

export type MewEventName = keyof MewClientEvents;

// ---------------------------------------------------------------------------
// MewClient
// ---------------------------------------------------------------------------

export interface MewClientOptions {
  /** Override how the WebSocket is constructed (e.g. inject `ws` in Node). */
  socketFactory?: SocketFactory;
  /** If true, log every wire message to the console. Useful for debugging. */
  debug?: boolean;
  /** Client identity used for capability-gated daemon features. */
  clientKind?: "web" | "desktop" | "remote";
  /** Pairing credentials for a client connecting to an explicit remote daemon. */
  remoteAuth?: { token: string; deviceName: string };
}

/**
 * Client for the mew daemon wire protocol. One client == one connection ==
 * one session. To run multiple sessions concurrently, create multiple
 * `MewClient` instances.
 */
export class MewClient {
  private readonly url: string;
  private readonly socketFactory: SocketFactory;
  private readonly debug: boolean;
  private readonly clientKind: "web" | "desktop" | "remote";
  private readonly remoteAuth?: { token: string; deviceName: string };
  private ws: MewWebSocket | null = null;
  private listeners = new Map<
    MewEventName,
    Set<(...args: unknown[]) => void>
  >();
  /** Promise resolved when the WebSocket opens. */
  private openPromise: Promise<void> | null = null;
  private connectionLifetime: AbortController | null = null;
  private protocolVersion = 0;
  private sessionId: string | null = null;
  private confirmedSessions = new Set<string>();
  private childStreamSubscriptions = new Map<string, number>();
  private browserFocusPreflight: Promise<boolean> | null = null;
  /** Messages currently projected from the most recent history pages. */
  private sessionHistoryMessages: Message[] = [];
  /** SessionReady has no request ID, so lifecycle requests share a queue. */
  private sessionCommandTail: Promise<void> = Promise.resolve();
  private pendingSessionCommands = 0;
  private scopedSessionFailures = false;
  private pendingPrompts = new Map<string, {
    requestId: string;
    socket: MewWebSocket;
    timeout: ReturnType<typeof setTimeout>;
    finish: (status: PromptReceipt["status"], message?: string) => void;
  }>();

  constructor(url: string, opts: MewClientOptions = {}) {
    this.url = url;
    this.socketFactory = opts.socketFactory ?? defaultSocketFactory;
    this.debug = opts.debug ?? false;
    this.clientKind = opts.clientKind ?? "web";
    this.remoteAuth = opts.remoteAuth;
  }

  /** Open the WebSocket connection. Idempotent. */
  connect(): Promise<void> {
    if (this.openPromise) return this.openPromise;
    let ws: MewWebSocket;
    try { ws = this.socketFactory(this.url); }
    catch (error) { return Promise.reject(error); }
    const lifetime = new AbortController();
    this.ws = ws;
    this.connectionLifetime = lifetime;
    this.openPromise = new Promise<void>((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timeout);
        this.off("remote-ready", onReady);
        this.off("errorMessage", onRemoteError);
        lifetime.signal.removeEventListener("abort", onDisconnected);
      };
      const onReady = () => { cleanup(); resolve(); };
      const onRemoteError = (message: { message: string }) => {
        cleanup();
        reject(new Error(message.message));
        this.disconnect();
      };
      const onDisconnected = () => { cleanup(); reject(lifetime.signal.reason); };
      const timeout = setTimeout(() => {
        cleanup();
        reject(new Error("The daemon connection did not open in time."));
        this.disconnect();
      }, 10000);
      lifetime.signal.addEventListener("abort", onDisconnected, { once: true });
      ws.addEventListener("open", () => {
        if (this.ws !== ws) return;
        if (this.debug) console.debug("[mew] open");
        this.emit("open");
        if (this.clientKind === "remote") {
          this.send({
            type: "remote_hello",
            token: this.remoteAuth?.token,
            device_name: this.remoteAuth?.deviceName ?? "remote client",
          });
          return;
        }
        onReady();
      });
      if (this.clientKind === "remote") {
        this.on("remote-ready", onReady);
        this.on("errorMessage", onRemoteError);
      }
      ws.addEventListener("message", (ev) => {
        if (this.ws !== ws) return;
        try {
          const msg = JSON.parse(ev.data) as ServerMessage;
          if (this.debug) console.debug("[mew] <-", msg);
          this.dispatch(msg);
        } catch (e) {
          this.emit("error", e);
        }
      });
      ws.addEventListener("close", (ev) => {
        if (this.debug) console.debug("[mew] close", ev);
        if (!this.endConnection(ws, `The daemon disconnected (${ev.code} ${ev.reason}).`)) return;
        this.emit("close", ev.code, ev.reason);
      });
      ws.addEventListener("error", (ev) => {
        if (this.debug) console.debug("[mew] error", ev);
        if (!this.endConnection(ws, "The daemon connection failed.")) return;
        this.emit("error", ev);
        this.emit("close", 1006, "The daemon connection failed.");
      });
    });
    return this.openPromise;
  }

  /** Close the current socket and discard its attachment confirmations. */
  disconnect(code = 1000, reason = "client disconnect") {
    for (const pending of [...this.pendingPrompts.values()]) {
      pending.finish("unknown");
    }
    this.pendingPrompts.clear();
    const socket = this.ws;
    if (!socket || !this.endConnection(socket, "The daemon disconnected.")) return;
    socket.close(code, reason);
    this.emit("close", code, reason);
  }

  private endConnection(socket: MewWebSocket, message: string): boolean {
    if (this.ws !== socket) return false;
    this.ws = null;
    this.openPromise = null;
    this.confirmedSessions.clear();
    this.childStreamSubscriptions.clear();
    this.browserFocusPreflight = null;
    this.protocolVersion = 0;
    this.scopedSessionFailures = false;
    this.sessionHistoryMessages = [];
    const wasSwitching = this.pendingSessionCommands > 0;
    this.pendingSessionCommands = 0;
    this.sessionCommandTail = Promise.resolve();
    const lifetime = this.connectionLifetime;
    this.connectionLifetime = null;
    lifetime?.abort(new Error(message));
    if (wasSwitching) this.emit("session-command-state");
    return true;
  }

  isConnected(): boolean {
    return this.ws !== null;
  }

  hasConfirmedSession(sessionId: string): boolean {
    return this.confirmedSessions.has(sessionId);
  }

  /** Commands for the active session need its current socket's confirmation. */
  isSessionAttached(sessionId: string): boolean {
    return this.sessionId === sessionId && this.hasConfirmedSession(sessionId);
  }

  /** True once the active attachment has no queued or in-flight lifecycle work. */
  isSessionStable(sessionId: string): boolean {
    return this.pendingSessionCommands === 0 && this.isSessionAttached(sessionId);
  }

  private requestSession(message: Extract<ClientMessage, { type: "new_session" | "attach_session" }>): Promise<string> {
    const connecting = this.connect();
    const signal = this.connectionLifetime?.signal;
    if (!signal) return connecting.then(() => { throw new Error("No daemon connection."); });
    const wasIdle = this.pendingSessionCommands++ === 0;
    const run = this.sessionCommandTail.then(async () => {
      await connecting;
      signal.throwIfAborted();
      const sessionId = message.type === "attach_session" ? message.session_id : null;
      if (sessionId !== null && this.isSessionAttached(sessionId)) return sessionId;
      return new Promise<string>((resolve, reject) => {
        const cleanup = () => {
          clearTimeout(timeout);
          signal.removeEventListener("abort", onDisconnect);
          this.off("session-ready", onReady);
          this.off("session-operation-failed", onFailure);
          this.off("errorMessage", onLegacyError);
        };
        const fail = (error: unknown) => { cleanup(); reject(error); };
        const onReady = (data: { session_id: string }) => {
          if (sessionId !== null && data.session_id !== sessionId) return;
          cleanup();
          resolve(data.session_id);
        };
        const onFailure = (data: SessionOperationFailed) => {
          if (data.operation !== (sessionId === null ? "create" : "attach") || data.session_id !== sessionId) return;
          fail(new Error(data.message));
        };
        const onLegacyError = ({ message }: { message: string }) => {
          if (!this.scopedSessionFailures) fail(new Error(message));
        };
        const onDisconnect = () => fail(signal.reason);
        const timeout = setTimeout(() => {
          fail(new Error("The daemon did not confirm the conversation request."));
          this.disconnect();
        }, 10000);
        signal.addEventListener("abort", onDisconnect, { once: true });
        this.on("session-ready", onReady);
        this.on("session-operation-failed", onFailure);
        this.on("errorMessage", onLegacyError);
        try { this.send(message); }
        catch (error) { fail(error); }
      });
    }).finally(() => {
      if (this.connectionLifetime?.signal !== signal) return;
      if (--this.pendingSessionCommands === 0) this.emit("session-command-state");
    });
    this.sessionCommandTail = run.then(
      () => undefined,
      () => undefined,
    );
    if (wasIdle) this.emit("session-command-state");
    return run;
  }

  /** Send `new_session`. Resolves with the daemon-assigned session id. */
  newSession(cwd: string | null = null, options?: { scratch?: boolean }): Promise<string> {
    const msg: Extract<ClientMessage, { type: "new_session" }> = {
      type: "new_session",
      cwd: options?.scratch ? null : cwd,
      client_kind: this.clientKind,
    };
    if (options?.scratch) {
      msg.scratch = true;
    }
    return this.requestSession(msg);
  }

  /** Send `prompt`. Streaming events are emitted via the registered handlers. */
  prompt(text: string, attachments: Attachment[] = []): void {
    this.send({ type: "prompt", text, attachments });
  }

  /** Resolve only when the daemon accepts the prompt in the specified session. */
  async submitPrompt(sessionId: string, text: string, attachments: Attachment[] = []): Promise<void> {
    const socket = this.ws;
    if (!socket || !this.isSessionAttached(sessionId)) throw new Error("This conversation is not attached to the daemon.");
    if (this.protocolVersion < 3) throw new Error("Update the daemon to enable confirmed prompt submission.");
    if (this.pendingPrompts.has(sessionId)) throw new Error("This conversation is already awaiting a prompt receipt.");
    const requestId = crypto.randomUUID();
    return new Promise((resolve, reject) => {
      const finish = (status: PromptReceipt["status"], message?: string) => {
        this.pendingPrompts.delete(sessionId);
        clearTimeout(pending.timeout);
        if (status === "accepted") resolve();
        else reject(new Error(message ?? (status === "unknown"
          ? "Submission could not be confirmed. Check the conversation before retrying."
          : "The daemon rejected the prompt.")));
      };
      const pending = { requestId, socket, finish, timeout: setTimeout(() => finish("unknown"), 15000) };
      this.pendingPrompts.set(sessionId, pending);
      try { this.send({ type: "submit_prompt", session_id: sessionId, request_id: requestId, text, attachments }); }
      catch (error) { finish("rejected", error instanceof Error ? error.message : undefined); }
    });
  }

  /** Compare and save one todo; resolve only after the daemon confirms it. */
  updateTodo(sessionId: string, edit: TodoEdit): Promise<Todo[]> {
    const requestId = crypto.randomUUID();
    return new Promise<Todo[]>((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timer);
        this.off("todo-updated", onSaved);
        this.off("todo-update-error", onError);
        this.off("close", onClose);
      };
      const onSaved = (data: { session_id: string; request_id: string; todos: Todo[] }) => {
        if (data.session_id !== sessionId || data.request_id !== requestId) return;
        cleanup();
        resolve(data.todos);
      };
      const onError = (data: { session_id: string; request_id: string; message: string }) => {
        if (data.session_id !== sessionId || data.request_id !== requestId) return;
        cleanup();
        reject(new Error(data.message));
      };
      const onClose = () => {
        cleanup();
        reject(new Error("daemon disconnected before confirming todo save"));
      };
      const timer = setTimeout(() => {
        cleanup();
        reject(new Error("todo save was not confirmed; update or reconnect the daemon before retrying"));
      }, 3000);
      this.on("todo-updated", onSaved);
      this.on("todo-update-error", onError);
      this.on("close", onClose);
      try {
        this.send({ type: "update_todo", session_id: sessionId, request_id: requestId, ...edit });
      } catch (error) {
        cleanup();
        reject(error);
      }
    });
  }

  /** Send `cancel` to abort the current turn. */
  cancel(): void {
    this.send({ type: "cancel" });
  }

  /** Inject guidance into the running turn's next request (steer the LLM).
   *  If no turn is running, it is picked up by the next turn. */
  guide(text: string): void {
    this.send({ type: "guide", text });
  }

  /**
   * Send a slash command (e.g. `/clear`, `/compact`). Returns the
   * `slash_result.text` if the daemon produces one.
   */
  slashCommand(command: string): Promise<string | null> {
    const signal = this.connectionLifetime?.signal;
    return new Promise<string | null>((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", onClose);
        this.off("slash-result", onResult);
      };
      const onResult = (data: { text: string }) => {
        cleanup();
        resolve(data.text);
      };
      const onClose = () => {
        cleanup();
        resolve(null);
      };
      // Daemon may not produce a SlashResult for unknown commands; resolve
      // null after a short grace period if nothing arrived.
      const timer = setTimeout(onClose, 5000);
      signal?.addEventListener("abort", onClose, { once: true });
      this.on("slash-result", onResult);
      try {
        this.send({ type: "slash_command", command });
      } catch (error) {
        cleanup();
        reject(error);
      }
    });
  }

  /** Respond to a `permission_request`. The callback in `on("permission-request", ...)` calls this. */
  respondToPermission(request_id: string, decision: PermissionDecision): void {
    this.send({ type: "permission_response", request_id, decision });
  }

  /** Respond to an `ask_user_request`. The UI calls this after the user
   *  submits answers to the questions. */
  respondToAskUser(request_id: string, answers: string[]): void {
    this.send({ type: "ask_user_response", request_id, answers });
  }

  /** Close one question while leaving the parent turn and other questions active. */
  cancelAskUser(request_id: string): void {
    this.send({ type: "ask_user_response", request_id, answers: [], cancelled: true });
  }

  /** Accept or reject a proposed goal using its original request ID. */
  respondToGoal(request_id: string, accepted: boolean): void {
    this.send({ type: "goal_response", request_id, accepted });
  }

  /** Attach to an existing session (active or idle). If the session is idle,
   *  the daemon loads its persisted history from disk and sends a
   *  `session-history` event. Resolves with the session id. */
  attachSession(session_id: string): Promise<string> {
    return this.requestSession({ type: "attach_session", session_id, client_kind: this.clientKind });
  }

  /** Request older messages for the attached session using the cursor from a
   *  previous history page. */
  loadSessionHistory(session_id: string, before: number, limit?: number): void {
    this.send({ type: "load_session_history", session_id, before, limit });
  }

  /** Request the whole-session turn index for the attached session. The
   *  daemon replies with a `session-index` event. */
  loadSessionIndex(session_id: string): void {
    this.send({ type: "load_session_index", session_id });
  }

  /** Read the next bounded UTF-8 chunk from a session-owned job. */
  readJobOutput(session_id: string, job_id: string, request_id: string, offset: number): void {
    this.send({ type: "read_job_output", session_id, job_id, request_id, offset });
  }

  /** Request a recorded child transcript without changing the attached session. */
  readSubagentHistory(session_id: string, child_session_id: string, request_id: string): void {
    this.send({ type: "read_subagent_history", session_id, child_session_id, request_id });
  }

  /** Send guidance to a running child of the attached conversation. */
  async guideSubagent(sessionId: string, childSessionId: string, text: string, requestId: string = crypto.randomUUID()): Promise<SubagentMessageReceipt> {
    if (!text.trim()) throw new Error("Write a message before sending guidance.");
    return this.requestSubagentReceipt({ type: "guide_subagent", session_id: sessionId, child_session_id: childSessionId, request_id: requestId, text });
  }

  /** Read a receipt without sending new guidance. */
  readSubagentMessageReceipt(sessionId: string, childSessionId: string, requestId: string): Promise<SubagentMessageReceipt> {
    return this.requestSubagentReceipt({ type: "read_subagent_message_receipt", session_id: sessionId, child_session_id: childSessionId, request_id: requestId });
  }

  private async requestSubagentReceipt(message: Extract<ClientMessage, { type: "guide_subagent" | "read_subagent_message_receipt" }>): Promise<SubagentMessageReceipt> {
    const { session_id, child_session_id, request_id } = message;
    if (!this.isSessionAttached(session_id)) throw new Error("The parent conversation is not attached.");
    const signal = this.connectionLifetime?.signal;
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timeout);
        signal?.removeEventListener("abort", unconfirmed);
        this.off("subagent-message-receipt", onReceipt);
      };
      const unconfirmed = () => {
        cleanup();
        resolve({ type: "subagent_message_receipt", session_id, child_session_id, request_id, status: "unknown" });
      };
      const onReceipt = (receipt: SubagentMessageReceipt) => {
        if (receipt.session_id !== session_id || receipt.child_session_id !== child_session_id || receipt.request_id !== request_id) return;
        cleanup();
        resolve(receipt);
      };
      const timeout = setTimeout(unconfirmed, 10000);
      signal?.addEventListener("abort", unconfirmed, { once: true });
      this.on("subagent-message-receipt", onReceipt);
      try {
        this.send(message);
      } catch (error) {
        cleanup();
        reject(error);
      }
    });
  }

  private awaitEvent<K extends MewEventName, R>(
    event: K,
    message: ClientMessage,
    select: (...args: Parameters<MewClientEvents[K]>) => R,
  ): Promise<R> {
    const signal = this.connectionLifetime?.signal;
    return new Promise<R>((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", onAbort);
        this.off(event, listener);
      };
      const listener = ((...args: Parameters<MewClientEvents[K]>) => {
        cleanup();
        resolve(select(...args));
      }) as MewClientEvents[K];
      const onAbort = () => {
        cleanup();
        reject(signal?.reason instanceof Error ? signal.reason : new Error("The daemon disconnected."));
      };
      const timer = setTimeout(() => {
        cleanup();
        reject(new Error(`Timed out waiting for ${event}.`));
      }, 15000);
      signal?.addEventListener("abort", onAbort, { once: true });
      this.on(event, listener);
      try {
        this.send(message);
      } catch (error) {
        cleanup();
        reject(error);
      }
    });
  }

  /** List all sessions known to the daemon (active + persisted idle).
   *  The daemon responds with a `session-list` event. */
  listSessions(): Promise<SessionInfo[]> {
    return this.awaitEvent("session-list", { type: "list_sessions" }, (data) => data.sessions);
  }

  /** Delete a session from disk and remove it from the active list. */
  deleteSession(session_id: string): void {
    this.send({ type: "delete_session", session_id });
  }

  /** Delete a conversation and wait for its matching daemon confirmation. */
  deleteSessionConfirmed(sessionId: string): Promise<void> {
    const requestId = crypto.randomUUID();
    const signal = this.connectionLifetime?.signal;
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timeout);
        signal?.removeEventListener("abort", onDisconnect);
        this.off("session-deletion-result", onReply);
      };
      const fail = (error: unknown) => { cleanup(); reject(error); };
      const unconfirmed = () => fail(new Error("Deletion could not be confirmed. Refresh sessions before retrying."));
      const onDisconnect = () => unconfirmed();
      const onReply = (result: SessionDeletionResult) => {
        if (result.session_id !== sessionId || result.request_id !== requestId) return;
        if (result.error != null) {
          fail(new Error(result.error));
          return;
        }
        cleanup();
        this.confirmedSessions.delete(sessionId);
        if (this.sessionId === sessionId) {
          this.sessionId = null;
          this.sessionHistoryMessages = [];
        }
        resolve();
      };
      const timeout = setTimeout(unconfirmed, 10000);
      this.on("session-deletion-result", onReply);
      signal?.addEventListener("abort", onDisconnect, { once: true });
      try { this.send({ type: "delete_session_confirmed", session_id: sessionId, request_id: requestId }); }
      catch (error) { fail(error); }
    });
  }

  /** Rename a session (set a custom title). Persists to disk and broadcasts. */
  renameSession(session_id: string, title: string): void {
    this.send({ type: "rename_session", session_id, title });
  }

  /** Enable or disable auto-generated session titles. */
  setAutoTitle(enabled: boolean): void {
    this.send({ type: "set_auto_title", enabled });
  }

  readAutomationSettings(): void {
    this.send({ type: "read_automation_settings" });
  }

  migrateAutomationSettings(title: boolean | null, summary: boolean | null): void {
    this.send({ type: "migrate_automation_settings", auto_title_enabled: title, auto_summary_enabled: summary });
  }

  readDaemonSettings(requestId: string): void {
    this.send({ type: "read_daemon_settings", request_id: requestId });
  }

  saveSessionDefaults(sessionId: string, requestId: string): void {
    this.send({ type: "save_session_defaults", session_id: sessionId, request_id: requestId });
  }

  resetSessionDefaults(requestId: string): void {
    this.send({ type: "reset_session_defaults", request_id: requestId });
  }

  revokeDevice(deviceId: string, requestId: string): void {
    this.send({ type: "revoke_device", device_id: deviceId, request_id: requestId });
  }

  setRemoteAccess(enabled: boolean, requestId: string): void {
    this.send({ type: "set_remote_access", enabled, request_id: requestId });
  }

  setWebSearchSettings(
    settings: { enabled?: boolean; provider?: string },
    requestId: string,
  ): void {
    this.send({ type: "set_web_search_settings", ...settings, request_id: requestId });
  }

  setRouterTiers(
    tiers: { provider: string; nano: string; micro: string; deci: string },
    requestId: string,
  ): void {
    this.send({ type: "set_router_tiers", ...tiers, request_id: requestId });
  }

  createPairingInvite(
    requestId: string,
    options?: { scope?: "observe" | "collaborate" | "control"; ttlSecs?: number },
  ): void {
    this.send({
      type: "create_pairing_invite",
      request_id: requestId,
      ...(options?.scope !== undefined ? { scope: options.scope } : {}),
      ...(options?.ttlSecs !== undefined ? { ttl_secs: options.ttlSecs } : {}),
    });
  }

  setAutoSummary(enabled: boolean): void {
    this.send({ type: "set_auto_summary", enabled });
  }

  /** List available models from all configured providers. */
  listModels(): Promise<ModelInfo[]> {
    return this.awaitEvent("model-list", { type: "list_models" }, (data) => data.models);
  }

  /** List skill and subagent definitions for the inline @ picker. */
  listMentionCandidates(): Promise<{ skills: MentionCandidate[]; subagents: MentionCandidate[] }> {
    return this.awaitEvent("mention-candidates", { type: "list_mention_candidates" }, (data) => data);
  }

  /** List dynamically registered plugin slash commands. */
  listPluginCommands(): Promise<PluginSlashCommand[]> {
    return this.awaitEvent("plugin-commands", { type: "list_plugin_commands" }, (data) => data.commands);
  }

  private awaitMatchingEvent<K extends MewEventName, R>(
    event: K,
    message: ClientMessage,
    timeoutMs: number,
    timeoutLabel: string,
    match: (...args: Parameters<MewClientEvents[K]>) => { ok: true; value: R } | { ok: false; error: string } | null,
  ): Promise<R> {
    const signal = this.connectionLifetime?.signal;
    return new Promise<R>((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", onAbort);
        this.off(event, listener);
      };
      const listener = ((...args: Parameters<MewClientEvents[K]>) => {
        const result = match(...args);
        if (result === null) return;
        cleanup();
        if (result.ok) resolve(result.value);
        else reject(new Error(result.error));
      }) as MewClientEvents[K];
      const onAbort = () => {
        cleanup();
        reject(signal?.reason instanceof Error ? signal.reason : new Error("The daemon disconnected."));
      };
      const timer = setTimeout(() => {
        cleanup();
        reject(new Error(`Timeout waiting for ${timeoutLabel}`));
      }, timeoutMs);
      signal?.addEventListener("abort", onAbort, { once: true });
      this.on(event, listener);
      try {
        this.send(message);
      } catch (error) {
        cleanup();
        reject(error);
      }
    });
  }

  /** Execute a plugin-registered slash command in the given session context. */
  executePluginCommand(
    sessionId: string,
    name: string,
    args: string,
    requestId = `pcmd_${Date.now()}_${Math.random().toString(36).slice(2)}`,
  ): Promise<string> {
    return this.awaitMatchingEvent(
      "plugin-command-result",
      { type: "execute_plugin_command", session_id: sessionId, name, args, request_id: requestId },
      10_000,
      `plugin command ${name}`,
      (data) => {
        if (data.session_id !== sessionId || data.request_id !== requestId) return null;
        return data.error ? { ok: false, error: data.error } : { ok: true, value: data.output ?? "" };
      },
    );
  }

  /** List sandboxed HTML UI panels declared by enabled extensions. */
  listPluginPanels(): Promise<PluginPanelInfo[]> {
    return this.awaitEvent("plugin-panels", { type: "list_plugin_panels" }, (data) => data.panels);
  }

  /** Read the HTML entry file for an extension UI panel. */
  readPluginPanel(
    extension: string,
    panelId: string,
    requestId = `ppanel_${Date.now()}_${Math.random().toString(36).slice(2)}`,
  ): Promise<string> {
    return this.awaitMatchingEvent(
      "plugin-panel-content",
      { type: "read_plugin_panel", extension, panel_id: panelId, request_id: requestId },
      10_000,
      `plugin panel ${extension}/${panelId}`,
      (data) => {
        if (data.extension !== extension || data.panel_id !== panelId || data.request_id !== requestId) return null;
        return data.error ? { ok: false, error: data.error } : { ok: true, value: data.html ?? "" };
      },
    );
  }

  /** Forward an action payload from a panel iframe to its owning extension. */
  sendPluginPanelAction(
    extension: string,
    panelId: string,
    sessionId: string,
    payload: unknown,
    requestId = `paction_${Date.now()}_${Math.random().toString(36).slice(2)}`,
  ): Promise<unknown> {
    return this.awaitMatchingEvent(
      "plugin-panel-action-result",
      { type: "plugin_panel_action", extension, panel_id: panelId, session_id: sessionId, request_id: requestId, payload },
      10_000,
      `panel action ${extension}/${panelId}`,
      (data) => {
        if (data.extension !== extension || data.panel_id !== panelId || data.request_id !== requestId) return null;
        return data.error ? { ok: false, error: data.error } : { ok: true, value: data.result };
      },
    );
  }

  /** Subscribe or unsubscribe to live per-token events from a persistent child session.
   * Ref-counted per `(sessionId, childSessionId)` so overlapping views (e.g. a panel
   * and a child tab) do not cancel each other's stream prematurely. */
  subscribeChildSession(sessionId: string, childSessionId: string, subscribe: boolean): void {
    const key = `${sessionId}\0${childSessionId}`;
    const current = this.childStreamSubscriptions.get(key) ?? 0;
    if (subscribe) {
      this.childStreamSubscriptions.set(key, current + 1);
      if (current === 0) {
        this.send({
          type: "subscribe_child_session",
          session_id: sessionId,
          child_session_id: childSessionId,
          subscribe: true,
        });
      }
      return;
    }
    if (current <= 0) return;
    if (current === 1) {
      this.childStreamSubscriptions.delete(key);
      this.send({
        type: "subscribe_child_session",
        session_id: sessionId,
        child_session_id: childSessionId,
        subscribe: false,
      });
    } else {
      this.childStreamSubscriptions.set(key, current - 1);
    }
  }

  /** Send a direct follow-up prompt to a persistent child session owned by `sessionId`. */
  promptChildSession(
    sessionId: string,
    childSessionId: string,
    text: string,
    requestId = `pchild_${Date.now()}_${Math.random().toString(36).slice(2)}`,
  ): Promise<void> {
    return this.awaitMatchingEvent(
      "subagent-message-receipt",
      { type: "prompt_child_session", session_id: sessionId, child_session_id: childSessionId, request_id: requestId, text },
      10_000,
      `child session prompt ${childSessionId}`,
      (receipt) => {
        if (
          receipt.session_id !== sessionId
          || receipt.child_session_id !== childSessionId
          || receipt.request_id !== requestId
        ) {
          return null;
        }
        if (receipt.status === "accepted") return { ok: true, value: undefined };
        return { ok: false, error: receipt.message ?? `prompt ${receipt.status}` };
      },
    );
  }

  /** Switch the active session to a different model. Resolves when the
   *  daemon confirms via `model-switched`. */
  switchModel(provider: string, model: string): Promise<{ provider: string; model: string }> {
    return this.awaitEvent("model-switched", { type: "switch_model", provider, model }, (data) => data);
  }

  /** List available personas for the active session. Resolves when the
   *  daemon replies with `persona-list`. */
  listPersonas(): Promise<PersonaInfo[]> {
    return this.awaitEvent("persona-list", { type: "list_personas" }, (data) => data.personas);
  }

  /** Switch the active session to a different persona. Fire-and-forget:
   *  the store is updated when the daemon confirms via `persona-switched`
   *  (handled by the bridge), so the caller doesn't need to await. */
  switchPersona(name: string): void {
    this.send({ type: "switch_persona", name });
  }

  /** Set or clear the thinking/reasoning variant. Pass empty string or
   *  "none" to disable. Numeric token budgets ride this call as the string
   *  convention `"budget:<n>"` (e.g. `"budget:8192"`); use
   *  `setThinkingBudget` for that. Resolves when the daemon confirms via
   *  `thinking-variant-changed`. Returns the resolved variant name, or
   *  null if thinking was disabled. */
  setThinkingVariant(variant: string): Promise<string | null> {
    return this.awaitEvent("thinking-variant-changed", { type: "set_thinking_variant", variant }, (data) => data.variant ?? null);
  }

  /** Set a numeric token budget for thinking via `setThinkingVariant`
   *  (`"budget:<n>"`). Only valid for models that declare a
   *  `thinking_budget` range. */
  setThinkingBudget(tokens: number): Promise<string | null> {
    return this.setThinkingVariant(`budget:${tokens}`);
  }

  /** Set the permission mode for the active session. Mode is one of:
   *  "standard", "permissive", "auto", "auto_plus", "dangerous".
   *  Resolves when the daemon confirms via `permission-mode-changed`. */
  setPermissionMode(mode: string): Promise<string | null> {
    return this.awaitEvent("permission-mode-changed", { type: "set_permission_mode", mode }, (data) => data.mode);
  }

  // -- Phase 2: groups & archive --
  createGroup(name: string, color?: string): void {
    this.send({ type: "create_group", name, color });
  }
  updateGroup(
    groupId: string,
    opts: { name?: string; color?: string | null; order?: number },
  ): void {
    this.send({ type: "update_group", group_id: groupId, ...opts });
  }
  deleteGroup(groupId: string): void {
    this.send({ type: "delete_group", group_id: groupId });
  }
  assignSessionGroup(
    sessionId: string,
    groupId: string | null,
    position?: number,
  ): void {
    this.send({
      type: "assign_session_group",
      session_id: sessionId,
      group_id: groupId,
      position,
    });
  }
  archiveSession(sessionId: string, archived: boolean): void {
    this.send({ type: "archive_session", session_id: sessionId, archived });
  }
  pinSession(sessionId: string, pinned: boolean): void {
    this.send({ type: "pin_session", session_id: sessionId, pinned });
  }

  /** Regenerate the session title from the first user message via LLM.
   *  The daemon broadcasts `session-title-changed` when done. */
  regenerateTitle(sessionId: string): void {
    this.send({ type: "regenerate_title", session_id: sessionId });
  }

  // -- Phase 3: file service --
  listDir(sessionId: string, path?: string): void {
    this.send({ type: "list_dir", session_id: sessionId, path, scoped_errors: true });
  }

  listFilesystemDir(path?: string): void {
    this.send({ type: "list_filesystem_dir", ...(path ? { path } : {}) });
  }
  readFilePreview(sessionId: string, path: string, maxBytes?: number): void {
    this.send({ type: "read_file_preview", session_id: sessionId, path, max_bytes: maxBytes, scoped_errors: true });
  }
  gitStatus(sessionId: string): void {
    this.send({ type: "git_status", session_id: sessionId, scoped_errors: true });
  }
  readSessionDiff(sessionId: string, requestId: string, path: string): void {
    this.send({ type: "read_session_file_diff", session_id: sessionId, request_id: requestId, path });
  }
  watchWorkspace(sessionId: string, enabled: boolean): void {
    this.send({ type: "watch_workspace", session_id: sessionId, enabled });
  }
  openPath(sessionId: string, path: string): void {
    this.send({ type: "open_path", session_id: sessionId, path });
  }

  unflagFile(sessionId: string, path: string): void {
    this.send({ type: "unflag_file", session_id: sessionId, path });
  }

  /** Ping the daemon; resolves with the daemon version once a pong arrives. */
  ping(): Promise<string> {
    return new Promise<string>((resolve, reject) => {
      const signal = this.connectionLifetime?.signal;
      const cleanup = () => {
        clearTimeout(timeout);
        this.off("pong", onPong);
        signal?.removeEventListener("abort", onDisconnect);
      };
      const onPong = (data: { version: string }) => {
        cleanup();
        resolve(data.version);
      };
      const fail = (error: unknown) => { cleanup(); reject(error); };
      const onDisconnect = () => fail(signal?.reason);
      const timeout = setTimeout(() => fail(new Error("The daemon did not respond to its protocol check.")), 3000);
      signal?.addEventListener("abort", onDisconnect, { once: true });
      this.on("pong", onPong);
      try { this.send({ type: "ping" }); }
      catch (error) { fail(error); }
    });
  }

  /** Upload an attachment blob to the daemon's content-addressed store. */
  uploadAttachment(
    dataBase64: string,
    mime: string,
    filename?: string,
  ): Promise<{ id: string; url: string; mime: string; size: number }> {
    const requestId = `att-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
    return new Promise((resolve, reject) => {
      const signal = this.connectionLifetime?.signal;
      const cleanup = () => {
        clearTimeout(timeout);
        this.off("attachment-uploaded", onUploaded);
        signal?.removeEventListener("abort", onDisconnect);
      };
      const onUploaded = (data: { request_id: string; id: string; url: string; mime: string; size: number }) => {
        if (data.request_id !== requestId) return;
        cleanup();
        resolve({ id: data.id, url: data.url, mime: data.mime, size: data.size });
      };
      const fail = (error: unknown) => { cleanup(); reject(error); };
      const onDisconnect = () => fail(signal?.reason);
      const timeout = setTimeout(() => fail(new Error("Attachment upload timed out.")), 15000);
      signal?.addEventListener("abort", onDisconnect, { once: true });
      this.on("attachment-uploaded", onUploaded);
      try {
        this.send({
          type: "upload_attachment",
          request_id: requestId,
          mime,
          ...(filename ? { filename } : {}),
          data_base64: dataBase64,
        });
      } catch (error) {
        fail(error);
      }
    });
  }

  /** Fetch an attachment blob by content ID from the daemon's blob store. */
  getAttachment(id: string): Promise<{ id: string; data_base64: string; size: number }> {
    const requestId = `att-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
    return new Promise((resolve, reject) => {
      const signal = this.connectionLifetime?.signal;
      const cleanup = () => {
        clearTimeout(timeout);
        this.off("attachment-data", onData);
        signal?.removeEventListener("abort", onDisconnect);
      };
      const onData = (data: { request_id: string; id: string; data_base64: string; size: number }) => {
        if (data.request_id !== requestId) return;
        cleanup();
        resolve({ id: data.id, data_base64: data.data_base64, size: data.size });
      };
      const fail = (error: unknown) => { cleanup(); reject(error); };
      const onDisconnect = () => fail(signal?.reason);
      const timeout = setTimeout(() => fail(new Error("Attachment fetch timed out.")), 15000);
      signal?.addEventListener("abort", onDisconnect, { once: true });
      this.on("attachment-data", onData);
      try {
        this.send({ type: "get_attachment", request_id: requestId, id });
      } catch (error) {
        fail(error);
      }
    });
  }

  /** Enqueue a follow-up or steer interruption message on a session. */
  enqueueMessage(
    sessionId: string,
    text: string,
    mode: QueueMode = "follow_up",
    attachments: Attachment[] = [],
  ): void {
    const requestId = `q-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
    this.send({
      type: "enqueue_message",
      session_id: sessionId,
      request_id: requestId,
      text,
      attachments,
      mode,
    });
  }

  /** Update text or promote mode on a queued message. */
  updateQueuedMessage(
    sessionId: string,
    id: string,
    patch: { text?: string; mode?: QueueMode },
  ): void {
    this.send({
      type: "update_queued_message",
      session_id: sessionId,
      id,
      ...(patch.text !== undefined ? { text: patch.text } : {}),
      ...(patch.mode !== undefined ? { mode: patch.mode } : {}),
    });
  }

  /** Remove a pending queued message before it runs. */
  removeQueuedMessage(sessionId: string, id: string): void {
    this.send({ type: "remove_queued_message", session_id: sessionId, id });
  }

  /** List known projects (recent session cwds). */
  listProjects(): void {
    this.send({ type: "list_projects" });
  }

  async registerBrowserPage(sessionId: string, pageInstance: string, cdpEndpoint: string, targetId: string, focusUrl?: string): Promise<void> {
    if (focusUrl !== undefined) {
      const socket = this.ws;
      if (!socket || !this.hasConfirmedSession(sessionId)) throw new Error("Browser input requires a confirmed session on this connection.");
      if (!this.browserFocusPreflight) {
        const check = new Promise<boolean>((resolve, reject) => {
          const cleanup = () => {
            clearTimeout(timeout);
            this.off("pong", onPong);
            this.off("close", onConnectionChanged);
            this.off("error", onConnectionChanged);
          };
          const onPong = (data: { browser_focus_preflight: boolean }) => { cleanup(); resolve(data.browser_focus_preflight); };
          const onConnectionChanged = () => {
            if (this.ws === socket) return;
            cleanup();
            reject(new Error("The daemon disconnected before confirming browser focus support."));
          };
          const timeout = setTimeout(() => { cleanup(); reject(new Error("The daemon did not confirm browser focus support.")); }, 3000);
          this.on("pong", onPong);
          this.on("close", onConnectionChanged);
          this.on("error", onConnectionChanged);
          try { this.send({ type: "ping" }); }
          catch (error) { cleanup(); reject(error); }
        });
        this.browserFocusPreflight = check;
        void check.catch(() => { if (this.browserFocusPreflight === check) this.browserFocusPreflight = null; });
      }
      const supported = await this.browserFocusPreflight;
      if (this.ws !== socket || !this.hasConfirmedSession(sessionId)) throw new Error("The daemon connection changed before browser page registration.");
      if (!supported) throw new Error("Update the daemon to enable safe browser input.");
    }
    return this.browserPageRequest({ type: "register_browser_page", session_id: sessionId, page_instance: pageInstance, cdp_endpoint: cdpEndpoint, target_id: targetId, focus_url: focusUrl });
  }

  unregisterBrowserPage(sessionId: string, pageInstance: string): Promise<void> {
    return this.browserPageRequest({ type: "unregister_browser_page", session_id: sessionId, page_instance: pageInstance });
  }

  private browserPageRequest(message: Extract<ClientMessage, { type: "register_browser_page" | "unregister_browser_page" }>): Promise<void> {
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timeout);
        this.off("browser-page-registration", onReply);
        this.off("close", onClose);
      };
      const onReply = (reply: { session_id: string; page_instance: string; error: string | null }) => {
        if (reply.session_id !== message.session_id || reply.page_instance !== message.page_instance) return;
        cleanup();
        if (reply.error) reject(new Error(reply.error));
        else resolve();
      };
      const onClose = () => { cleanup(); reject(new Error("The daemon disconnected while updating the browser page.")); };
      const timeout = setTimeout(() => { cleanup(); reject(new Error("The daemon did not acknowledge the browser page.")); }, 10000);
      this.on("browser-page-registration", onReply);
      this.on("close", onClose);
      try { this.send(message); }
      catch (error) { cleanup(); reject(error); }
    });
  }

  browserOpen(url: string, tabId?: string): void { this.send({ type: "browser_open", url, tab_id: tabId }); }
  browserSnapshot(tabId?: string): void { this.send({ type: "browser_snapshot", tab_id: tabId }); }
  browserScreenshot(annotate = false, tabId?: string): void { this.send({ type: "browser_screenshot", annotate, tab_id: tabId }); }
  browserClick(selector: string, tabId?: string): void { this.send({ type: "browser_click", selector, tab_id: tabId }); }
  browserFill(selector: string, text: string, tabId?: string): void { this.send({ type: "browser_fill", selector, text, tab_id: tabId }); }
  browserPress(key: string, tabId?: string): void { this.send({ type: "browser_press", key, tab_id: tabId }); }
  browserClose(tabId?: string): void { this.send({ type: "browser_close", tab_id: tabId }); }

  terminalOpen(rows: number, cols: number, options?: { pixelWidth?: number; pixelHeight?: number; cwd?: string }): void {
    this.send({
      type: "terminal_open",
      rows,
      cols,
      ...(options?.pixelWidth !== undefined ? { pixel_width: options.pixelWidth } : {}),
      ...(options?.pixelHeight !== undefined ? { pixel_height: options.pixelHeight } : {}),
      ...(options?.cwd !== undefined ? { cwd: options.cwd } : {}),
    });
  }

  terminalList(): void {
    this.send({ type: "terminal_list" });
  }

  terminalAttach(terminalId: string, options?: { rows?: number; cols?: number; pixelWidth?: number; pixelHeight?: number }): void {
    this.send({
      type: "terminal_attach",
      terminal_id: terminalId,
      ...(options?.rows !== undefined ? { rows: options.rows } : {}),
      ...(options?.cols !== undefined ? { cols: options.cols } : {}),
      ...(options?.pixelWidth !== undefined ? { pixel_width: options.pixelWidth } : {}),
      ...(options?.pixelHeight !== undefined ? { pixel_height: options.pixelHeight } : {}),
    });
  }

  terminalDetach(terminalId: string): void {
    this.send({ type: "terminal_detach", terminal_id: terminalId });
  }

  terminalInput(terminalId: string, bytes: Uint8Array | number[]): void {
    const arr = Array.isArray(bytes) ? Uint8Array.from(bytes) : bytes;
    this.send({
      type: "terminal_input",
      terminal_id: terminalId,
      data_base64: encodeTerminalBytesBase64(arr),
    });
  }

  terminalResize(terminalId: string, rows: number, cols: number, options?: { pixelWidth?: number; pixelHeight?: number }): void {
    this.send({
      type: "terminal_resize",
      terminal_id: terminalId,
      rows,
      cols,
      ...(options?.pixelWidth !== undefined ? { pixel_width: options.pixelWidth } : {}),
      ...(options?.pixelHeight !== undefined ? { pixel_height: options.pixelHeight } : {}),
    });
  }

  terminalClose(terminalId: string): void {
    this.send({ type: "terminal_close", terminal_id: terminalId });
  }

  // -------------------------------------------------------------------------
  // Event registration
  // -------------------------------------------------------------------------

  on<E extends MewEventName>(event: E, cb: MewClientEvents[E]): void {
    let set = this.listeners.get(event);
    if (!set) {
      set = new Set();
      this.listeners.set(event, set);
    }
    set.add(cb as (...args: unknown[]) => void);
  }

  off<E extends MewEventName>(event: E, cb: MewClientEvents[E]): void {
    this.listeners.get(event)?.delete(cb as (...args: unknown[]) => void);
  }

  private emit<E extends MewEventName>(
    event: E,
    ...args: Parameters<MewClientEvents[E]>
  ): void {
    const set = this.listeners.get(event);
    if (!set) return;
    for (const cb of set) {
      try {
        (cb as (...a: unknown[]) => void)(...args);
      } catch (e) {
        // Never let one listener's throw break the dispatch loop.
        console.error("[mew] listener for", event, "threw:", e);
      }
    }
  }

  // -------------------------------------------------------------------------
  // Wire dispatch
  // -------------------------------------------------------------------------

  private dispatch(msg: ServerMessage): void {
    switch (msg.type) {
      case "daemon_settings":
        this.emit("daemon-settings", {
          request_id: msg.request_id,
          defaults: msg.defaults,
          devices: msg.devices,
          ...(msg.automation !== undefined ? { automation: msg.automation } : {}),
          ...(msg.remote !== undefined ? { remote: msg.remote } : {}),
          ...(msg.web_search !== undefined ? { web_search: msg.web_search } : {}),
          ...(msg.router !== undefined ? { router: msg.router } : {}),
        });
        break;
      case "pairing_invite":
        this.emit("pairing-invite", {
          request_id: msg.request_id,
          node_id: msg.node_id,
          payload: msg.payload,
          expires_at: msg.expires_at,
        });
        break;
      case "automation_settings":
        this.emit("automation-settings", { auto_title_enabled: msg.auto_title_enabled, auto_summary_enabled: msg.auto_summary_enabled, ...(msg.initialized === undefined ? {} : { initialized: msg.initialized }) });
        break;
      case "auto_summary_changed":
        this.emit("auto-summary-changed", { enabled: msg.enabled });
        break;
      case "daemon_settings_failed":
        this.emit("daemon-settings-failed", { request_id: msg.request_id, message: msg.message });
        break;
      case "session_ready":
        this.sessionId = msg.session_id;
        this.confirmedSessions.add(msg.session_id);
        this.sessionHistoryMessages = [];
        this.emit("session-ready", {
          session_id: msg.session_id,
          cwd: msg.cwd,
          scratch: msg.scratch,
          model: msg.model,
          provider: msg.provider,
          permission_mode: msg.permission_mode,
        });
        break;
      case "session_operation_failed":
        this.scopedSessionFailures = true;
        this.emit("session-operation-failed", msg);
        break;
      case "session_deletion_result":
        this.emit("session-deletion-result", msg);
        break;
      case "prompt_receipt": {
        const pending = this.pendingPrompts.get(msg.session_id);
        if (pending && pending.socket === this.ws && pending.requestId === msg.request_id) {
          pending.finish(msg.status, msg.message);
        }
        this.emit("prompt-receipt", msg);
        break;
      }
      case "remote_ready":
        this.emit("remote-ready", { scope: msg.scope });
        break;
      case "provider":
        this.emit("provider", msg.event);
        break;
      case "user_message":
        this.emit("user-message", {
          text: msg.text,
          ...(msg.request_id !== undefined ? { request_id: msg.request_id } : {}),
          ...(msg.steered ? { steered: true } : {}),
        });
        break;
      case "tool_start":
        this.emit("tool-start", { call_id: msg.call_id });
        break;
      case "tool_end":
        this.emit("tool-end", { call_id: msg.call_id, success: msg.success });
        break;
      case "nested_tool_start":
        this.emit("nested-tool-start", {
          parent_call_id: msg.parent_call_id, call_id: msg.call_id,
          tool_name: msg.tool_name, input: msg.input,
        });
        break;
      case "nested_tool_end":
        this.emit("nested-tool-end", {
          parent_call_id: msg.parent_call_id, call_id: msg.call_id,
          success: msg.success, error: msg.error, output_bytes: msg.output_bytes,
        });
        break;
      case "part_updated":
        this.emit("part-updated", { part_id: msg.part_id, part: msg.part });
        break;
      case "tool_progress":
        this.emit("tool-progress", { call_id: msg.call_id, chunk: msg.chunk });
        break;
      case "permission_request":
        this.emit(
          "permission-request",
          {
            request_id: msg.request_id,
            tool_name: msg.tool_name,
            input: msg.input,
          },
          (decision) => this.respondToPermission(msg.request_id, decision),
        );
        break;
      case "workspace_permission_request":
        this.emit(
          "workspace-permission-request",
          {
            request_id: msg.request_id,
            path: msg.path,
          },
          (decision) => this.respondToPermission(msg.request_id, decision),
        );
        break;
      case "ask_user_request":
        this.emit("ask-user-request", {
          ...(msg.subagent ? { subagent: msg.subagent } : {}),
          request_id: msg.request_id,
          call_id: msg.call_id,
          questions: msg.questions,
        });
        break;
      case "goal_proposed":
        this.emit("goal-proposed", {
          request_id: msg.request_id,
          call_id: msg.call_id,
          objective: msg.objective,
        });
        break;
      case "subagent_permission_request":
        this.emit(
          "permission-request",
          {
            request_id: msg.request_id,
            parent_call_id: msg.parent_call_id,
            tool_name: msg.tool_name,
            input: msg.input,
          },
          (decision) => this.respondToPermission(msg.request_id, decision),
        );
        break;
      case "subagent_start":
        this.emit("subagent-start", {
          parent_call_id: msg.parent_call_id,
          name: msg.name,
          child_session_id: msg.child_session_id,
          display_name: msg.display_name,
        });
        break;
      case "subagent_status":
        this.emit("subagent-status", {
          parent_call_id: msg.parent_call_id,
          tool_name: msg.tool_name,
          message: msg.message,
        });
        break;
      case "subagent_end":
        this.emit("subagent-end", {
          parent_call_id: msg.parent_call_id,
          child_session_id: msg.child_session_id,
          outcome: normalizeSubagentOutcome(msg.outcome),
          manifests: msg.manifests ?? [],
        });
        break;
      case "todo_updated":
        this.emit("todo-updated", msg);
        break;
      case "todo_update_error":
        this.emit("todo-update-error", msg);
        break;
      case "todos_updated":
        this.emit("todos-updated", { todos: msg.todos });
        break;
      case "job_update":
        this.emit("job-update", {
          job_id: msg.job_id,
          command: msg.command,
          state: msg.state,
        });
        break;
      case "session_activity_snapshot":
        this.emit("session-activity-snapshot", {
          session_id: msg.session_id,
          subagents: msg.subagents,
          jobs: msg.jobs,
        });
        break;
      case "slash_result":
        this.emit("slash-result", { text: msg.text });
        break;
      case "request_resolved":
        this.emit("request-resolved", { request_id: msg.request_id });
        break;
      case "session_cleared":
        this.emit("session-cleared");
        break;
      case "session_list":
        this.emit("session-list", { sessions: msg.sessions });
        break;
      case "session_history":
        this.sessionHistoryMessages = msg.messages;
        this.emit("session-history", { messages: msg.messages });
        if (this.sessionId && this.isSessionAttached(this.sessionId)) {
          this.emit("session-history-page", { session_id: this.sessionId, messages: msg.messages, replace: true });
        }
        break;
      case "session_index":
        if (this.isSessionAttached(msg.session_id)) {
          this.emit("session-index", { session_id: msg.session_id, turns: msg.turns });
        }
        break;
      case "job_output":
        this.emit("job-output", { session_id: msg.session_id, job_id: msg.job_id, request_id: msg.request_id, offset: msg.offset, next_offset: msg.next_offset, output: msg.output, done: msg.done, incomplete: msg.incomplete });
        break;
      case "job_output_error":
        this.emit("job-output-error", { session_id: msg.session_id, job_id: msg.job_id, request_id: msg.request_id, message: msg.message });
        break;
      case "subagent_history":
        this.emit("subagent-history", { session_id: msg.session_id, child_session_id: msg.child_session_id, request_id: msg.request_id, messages: msg.messages, error: msg.error });
        break;
      case "subagent_message_receipt":
        this.emit("subagent-message-receipt", msg);
        break;
      case "session_history_page": {
        if (!this.isSessionAttached(msg.session_id)) break;
        this.emit("session-history-page", msg);
        if (this.listeners.get("session-history")?.size) {
          this.sessionHistoryMessages = msg.replace
            ? msg.messages
            : [...msg.messages, ...this.sessionHistoryMessages];
          this.emit("session-history", { messages: this.sessionHistoryMessages });
        }
        break;
      }
      case "model_list":
        this.emit("model-list", { models: msg.models });
        break;
      case "mention_candidates":
        this.emit("mention-candidates", { skills: msg.skills, subagents: msg.subagents });
        break;
      case "plugin_commands":
        this.emit("plugin-commands", { commands: msg.commands });
        break;
      case "plugin_command_result":
        this.emit("plugin-command-result", {
          session_id: msg.session_id,
          request_id: msg.request_id,
          output: msg.output ?? null,
          error: msg.error ?? null,
        });
        break;
      case "plugin_panels":
        this.emit("plugin-panels", { panels: msg.panels });
        break;
      case "plugin_panel_content":
        this.emit("plugin-panel-content", {
          extension: msg.extension,
          panel_id: msg.panel_id,
          request_id: msg.request_id,
          html: msg.html ?? null,
          error: msg.error ?? null,
        });
        break;
      case "plugin_panel_action_result":
        this.emit("plugin-panel-action-result", {
          extension: msg.extension,
          panel_id: msg.panel_id,
          request_id: msg.request_id,
          result: msg.result,
          error: msg.error ?? null,
        });
        break;
      case "plugin_panel_event":
        this.emit("plugin-panel-event", {
          extension: msg.extension,
          panel_id: msg.panel_id,
          session_id: msg.session_id ?? null,
          payload: msg.payload,
        });
        break;
      case "plugin_panel_open":
        this.emit("plugin-panel-open", {
          extension: msg.extension,
          panel_id: msg.panel_id,
          session_id: msg.session_id ?? null,
          title: msg.title ?? null,
        });
        break;
      case "plugin_panel_status":
        this.emit("plugin-panel-status", {
          extension: msg.extension,
          panel_id: msg.panel_id,
          session_id: msg.session_id ?? null,
          status: msg.status,
          badge: msg.badge ?? null,
        });
        break;
      case "child_session_stream":
        this.emit("child-session-stream", {
          session_id: msg.session_id,
          child_session_id: msg.child_session_id,
          event: msg.event,
        });
        break;
      case "model_switched":
        this.emit("model-switched", {
          provider: msg.provider,
          model: msg.model,
        });
        break;
      case "persona_list":
        this.emit("persona-list", { personas: msg.personas });
        break;
      case "persona_switched":
        this.emit("persona-switched", { name: msg.name });
        break;
      case "thinking_variant_changed":
        this.emit("thinking-variant-changed", {
          variant: msg.variant ?? null,
        });
        break;
      case "permission_mode_changed":
        this.emit("permission-mode-changed", { mode: msg.mode });
        break;
      case "client_attached":
        this.emit("client-attached", {
          client_id: msg.client_id,
          client_kind: msg.client_kind,
        });
        break;
      case "client_detached":
        this.emit("client-detached", { client_id: msg.client_id });
        break;
      case "session_title_changed":
        this.emit("session-title-changed", {
          session_id: msg.session_id,
          title: msg.title,
        });
        break;
      case "session_summary_changed":
        this.emit("session-summary-changed", {
          session_id: msg.session_id,
          summary: msg.summary,
        });
        break;
      case "session_activity_changed":
        this.emit("session-activity-changed", {
          session_id: msg.session_id,
          activity: msg.activity,
          ...(msg.cancelled ? { cancelled: true } : {}),
        });
        break;
      case "session_stats_changed":
        this.emit("session-stats-changed", {
          session_id: msg.session_id,
          added: msg.added,
          removed: msg.removed,
          files_changed: msg.files_changed,
        });
        break;
      case "group_list":
        this.emit("group-list", { groups: msg.groups });
        break;
      case "groups_changed":
        this.emit("groups-changed", { groups: msg.groups });
        break;
      case "dir_listing":
        this.emit("dir-listing", { session_id: msg.session_id, path: msg.path, entries: msg.entries });
        break;
      case "dir_listing_error":
        this.emit("dir-listing", { session_id: msg.session_id, path: msg.path, entries: [], error: msg.error });
        break;
      case "filesystem_dir_listing":
        this.emit("filesystem-dir-listing", { path: msg.path, entries: msg.entries });
        break;
      case "file_preview":
        this.emit("file-preview", {
          session_id: msg.session_id,
          path: msg.path,
          content: msg.content,
          truncated: msg.truncated,
          language: msg.language,
        });
        break;
      case "file_preview_error":
        this.emit("file-preview", { session_id: msg.session_id, path: msg.path, content: "", truncated: false, error: msg.error });
        break;
      case "git_status_error":
        this.emit("git-status-result", { session_id: msg.session_id, entries: [], error: msg.error });
        break;
      case "git_status_result":
        this.emit("git-status-result", { session_id: msg.session_id, entries: msg.entries });
        break;
      case "session_diff":
        this.emit("session-diff", { session_id: msg.session_id, request_id: msg.request_id, files: msg.files });
        break;
      case "session_diff_error":
        this.emit("session-diff-error", { session_id: msg.session_id, request_id: msg.request_id, message: msg.message });
        break;
      case "fs_changed":
        this.emit("fs-changed", { session_id: msg.session_id, paths: msg.paths });
        break;
      case "session_usage_changed":
        this.emit("session-usage-changed", {
          session_id: msg.session_id,
          usage: msg.usage,
          context_tokens: msg.context_tokens,
        });
        break;
      case "session_alert":
        this.emit("session-alert", {
          session_id: msg.session_id,
          title: msg.title,
          kind: msg.kind,
          detail: msg.detail,
        });
        break;
      case "flagged_files_changed":
        this.emit("flagged-files-changed", {
          session_id: msg.session_id,
          files: msg.files,
        });
        break;
      case "session_meta_changed":
        this.emit("session-meta-changed", {
          session_id: msg.session_id,
          archived: msg.archived,
          pinned: msg.pinned,
          group_id: msg.group_id,
        });
        break;
      case "session_attention_changed":
        this.emit("session-attention-changed", {
          session_id: msg.session_id,
          pending_permissions: msg.pending_permissions,
          pending_questions: msg.pending_questions,
        });
        break;
      case "error":
        this.emit("errorMessage", { message: msg.message });
        break;
      case "error_event":
        this.emit("errorEvent", { message: msg.message });
        break;
      case "pong": {
        this.scopedSessionFailures ||= msg.scoped_session_failures ?? false;
        this.protocolVersion = msg.protocol_version ?? 0;
        const socket = this.ws;
        for (const [sessionId, pending] of this.pendingPrompts) {
          if (!socket || pending.socket === socket) continue;
          if (this.protocolVersion < 3) {
            pending.finish("unknown");
            continue;
          }
          pending.socket = socket;
          try { this.send({ type: "read_prompt_receipt", session_id: sessionId, request_id: pending.requestId }); }
          catch { pending.finish("unknown"); }
        }
        this.emit("pong", { version: msg.version, protocol_version: this.protocolVersion, browser_focus_preflight: msg.browser_focus_preflight ?? false });
        break;
      }
      case "project_list":
        this.emit("project-list", { projects: msg.projects });
        break;
      case "browser_page_registration":
        this.emit("browser-page-registration", { session_id: msg.session_id, page_instance: msg.page_instance, error: msg.error });
        break;
      case "browser_snapshot":
        this.emit("browser-snapshot", { snapshot: msg.snapshot, url: msg.url, title: msg.title, tabId: msg.tab_id });
        break;
      case "browser_screenshot":
        this.emit("browser-screenshot", { data: msg.data, url: msg.url, tabId: msg.tab_id });
        break;
      case "browser_state":
        this.emit("browser-state", { open: msg.open, url: msg.url, title: msg.title, tabId: msg.tab_id });
        break;
      case "browser_error":
        this.emit("browser-error", { message: msg.message, tabId: msg.tab_id });
        break;
      case "attachment_uploaded":
        this.emit("attachment-uploaded", {
          request_id: msg.request_id,
          id: msg.id,
          url: msg.url,
          mime: msg.mime,
          size: msg.size,
        });
        break;
      case "attachment_data":
        this.emit("attachment-data", {
          request_id: msg.request_id,
          id: msg.id,
          data_base64: msg.data_base64,
          size: msg.size,
        });
        break;
      case "file_bytes":
        this.emit("file-bytes", {
          request_id: msg.request_id,
          session_id: msg.session_id,
          path: msg.path,
          mime: msg.mime,
          data_base64: msg.data_base64,
          size: msg.size,
          ...(msg.error !== undefined ? { error: msg.error } : {}),
        });
        break;
      case "artifact_file":
        this.emit("artifact-file", {
          request_id: msg.request_id,
          mime: msg.mime,
          data_base64: msg.data_base64,
          ...(msg.error !== undefined ? { error: msg.error } : {}),
        });
        break;
      case "session_queue_changed":
        this.emit("session-queue-changed", {
          session_id: msg.session_id,
          items: msg.items,
        });
        break;
      case "session_compacting":
        this.emit("session-compacting", {
          session_id: msg.session_id,
          active: msg.active,
          ...(msg.removed !== undefined ? { removed: msg.removed } : {}),
          ...(msg.summary !== undefined ? { summary: msg.summary } : {}),
        });
        break;
      case "terminal_opened":
        this.emit("terminal-opened", {
          terminal_id: msg.terminal_id,
          ...(msg.cwd !== undefined ? { cwd: msg.cwd } : {}),
          ...(msg.rows !== undefined ? { rows: msg.rows } : {}),
          ...(msg.cols !== undefined ? { cols: msg.cols } : {}),
        });
        break;
      case "terminal_output":
        this.emit("terminal-output", {
          terminal_id: msg.terminal_id,
          bytes: msg.data_base64 ? decodeTerminalBytesBase64(msg.data_base64) : (msg.bytes ?? []),
        });
        break;
      case "terminal_list":
        this.emit("terminal-list", { terminals: msg.terminals });
        break;
      case "terminal_exited":
        this.emit("terminal-exited", { terminal_id: msg.terminal_id, status: msg.status });
        break;
      case "terminal_error":
        this.emit("terminal-error", { terminal_id: msg.terminal_id ?? null, message: msg.message });
        break;
      default: {
        // Exhaustiveness check: adding a new ServerMessage variant
        // without handling it here becomes a TypeScript error.
        const _exhaustive: never = msg;
        throw new Error(`unhandled ServerMessage: ${(_exhaustive as { type: string }).type}`);
      }
    }
  }

  private send(msg: ClientMessage): void {
    if (this.pendingSessionCommands > 0 && [
      "prompt", "cancel", "guide", "slash_command", "switch_model", "switch_persona",
      "set_thinking_variant", "set_permission_mode", "set_auto_title", "set_auto_summary", "migrate_automation_settings",
    ].includes(msg.type)) {
      throw new Error("Wait until switching conversations finishes.");
    }
    if (!this.ws) throw new Error("not connected");
    if (this.debug) console.debug("[mew] ->", msg);
    this.ws.send(JSON.stringify(msg));
  }

  /** Return the last confirmed session ID, which can outlive its connection. */
  getSessionId(): string | null {
    return this.sessionId;
  }
}
