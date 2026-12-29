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
export type ClientMessage = {
    type: "remote_hello";
    token?: string;
    device_name: string;
} | {
    type: "new_session";
    cwd: string | null;
    scratch?: boolean;
    client_kind: string;
} | {
    type: "attach_session";
    session_id: string;
    client_kind: string;
} | {
    type: "load_session_history";
    session_id: string;
    before: number;
    limit?: number;
} | {
    type: "load_session_index";
    session_id: string;
} | {
    type: "read_job_output";
    session_id: string;
    job_id: string;
    request_id: string;
    offset: number;
} | {
    type: "read_subagent_history";
    session_id: string;
    child_session_id: string;
    request_id: string;
} | {
    type: "guide_subagent";
    session_id: string;
    child_session_id: string;
    request_id: string;
    text: string;
} | {
    type: "read_subagent_message_receipt";
    session_id: string;
    child_session_id: string;
    request_id: string;
} | {
    type: "list_sessions";
} | {
    type: "delete_session";
    session_id: string;
} | {
    type: "delete_session_confirmed";
    session_id: string;
    request_id: string;
} | {
    type: "rename_session";
    session_id: string;
    title: string;
} | {
    type: "set_auto_title";
    enabled: boolean;
} | {
    type: "read_automation_settings";
} | {
    type: "migrate_automation_settings";
    auto_title_enabled: boolean | null;
    auto_summary_enabled: boolean | null;
} | {
    type: "read_daemon_settings";
    request_id: string;
} | {
    type: "save_session_defaults";
    session_id: string;
    request_id: string;
} | {
    type: "reset_session_defaults";
    request_id: string;
} | {
    type: "revoke_device";
    device_id: string;
    request_id: string;
} | {
    type: "set_remote_access";
    enabled: boolean;
    request_id: string;
} | {
    type: "set_web_search_settings";
    enabled?: boolean;
    provider?: string;
    request_id: string;
} | {
    type: "set_router_tiers";
    provider: string;
    nano: string;
    micro: string;
    deci: string;
    request_id: string;
} | {
    type: "create_pairing_invite";
    request_id: string;
    scope?: "observe" | "collaborate" | "control";
    ttl_secs?: number;
} | {
    type: "set_auto_summary";
    enabled: boolean;
} | {
    type: "prompt";
    text: string;
    attachments: Attachment[];
} | {
    type: "submit_prompt";
    session_id: string;
    request_id: string;
    text: string;
    attachments: Attachment[];
} | {
    type: "read_prompt_receipt";
    session_id: string;
    request_id: string;
} | {
    type: "cancel";
} | {
    type: "guide";
    text: string;
} | {
    type: "permission_response";
    request_id: string;
    decision: PermissionDecision;
} | {
    type: "ask_user_response";
    request_id: string;
    answers: string[];
    cancelled?: boolean;
} | {
    type: "goal_response";
    request_id: string;
    accepted: boolean;
} | {
    type: "slash_command";
    command: string;
} | {
    type: "list_models";
} | {
    type: "list_mention_candidates";
} | {
    type: "list_plugin_commands";
} | {
    type: "execute_plugin_command";
    session_id: string;
    name: string;
    args: string;
    request_id: string;
} | {
    type: "list_plugin_panels";
} | {
    type: "read_plugin_panel";
    extension: string;
    panel_id: string;
    request_id: string;
} | {
    type: "plugin_panel_action";
    extension: string;
    panel_id: string;
    session_id: string;
    request_id: string;
    payload: unknown;
} | {
    type: "subscribe_child_session";
    session_id: string;
    child_session_id: string;
    subscribe: boolean;
} | {
    type: "prompt_child_session";
    session_id: string;
    child_session_id: string;
    request_id: string;
    text: string;
} | {
    type: "switch_model";
    provider: string;
    model: string;
} | {
    type: "list_personas";
} | {
    type: "switch_persona";
    name: string;
} | {
    type: "set_thinking_variant";
    variant: string;
} | {
    type: "set_permission_mode";
    mode: string;
} | {
    type: "create_group";
    name: string;
    color?: string;
} | {
    type: "update_group";
    group_id: string;
    name?: string;
    color?: string | null;
    order?: number;
} | {
    type: "delete_group";
    group_id: string;
} | {
    type: "assign_session_group";
    session_id: string;
    group_id?: string | null;
    position?: number;
} | {
    type: "archive_session";
    session_id: string;
    archived: boolean;
} | {
    type: "pin_session";
    session_id: string;
    pinned: boolean;
} | {
    type: "regenerate_title";
    session_id: string;
} | {
    type: "list_dir";
    session_id: string;
    path?: string;
    scoped_errors?: boolean;
} | {
    type: "read_file_preview";
    session_id: string;
    path: string;
    max_bytes?: number;
    scoped_errors?: boolean;
} | ({
    type: "update_todo";
    session_id: string;
    request_id: string;
} & TodoEdit) | {
    type: "git_status";
    session_id: string;
    scoped_errors?: boolean;
} | {
    type: "read_session_file_diff";
    session_id: string;
    request_id: string;
    path: string;
} | {
    type: "watch_workspace";
    session_id: string;
    enabled: boolean;
} | {
    type: "open_path";
    session_id: string;
    path: string;
} | {
    type: "unflag_file";
    session_id: string;
    path: string;
} | {
    type: "ping";
} | {
    type: "list_projects";
} | {
    type: "list_filesystem_dir";
    path?: string;
} | {
    type: "register_browser_page";
    session_id: string;
    page_instance: string;
    cdp_endpoint: string;
    target_id: string;
    focus_url?: string;
} | {
    type: "unregister_browser_page";
    session_id: string;
    page_instance: string;
} | {
    type: "browser_open";
    url: string;
    tab_id?: string;
} | {
    type: "browser_snapshot";
    tab_id?: string;
} | {
    type: "browser_screenshot";
    annotate: boolean;
    tab_id?: string;
} | {
    type: "browser_click";
    selector: string;
    tab_id?: string;
} | {
    type: "browser_fill";
    selector: string;
    text: string;
    tab_id?: string;
} | {
    type: "browser_press";
    key: string;
    tab_id?: string;
} | {
    type: "browser_close";
    tab_id?: string;
} | {
    type: "upload_attachment";
    request_id: string;
    mime: string;
    filename?: string;
    data_base64: string;
} | {
    type: "get_attachment";
    request_id: string;
    id: string;
} | {
    type: "enqueue_message";
    session_id: string;
    request_id: string;
    text: string;
    attachments: Attachment[];
    mode: QueueMode;
} | {
    type: "update_queued_message";
    session_id: string;
    id: string;
    text?: string;
    mode?: QueueMode;
} | {
    type: "remove_queued_message";
    session_id: string;
    id: string;
} | {
    type: "terminal_open";
    rows: number;
    cols: number;
    pixel_width?: number;
    pixel_height?: number;
    cwd?: string;
} | {
    type: "terminal_input";
    terminal_id: string;
    bytes?: number[];
    data_base64?: string;
} | {
    type: "terminal_resize";
    terminal_id: string;
    rows: number;
    cols: number;
    pixel_width?: number;
    pixel_height?: number;
} | {
    type: "terminal_close";
    terminal_id: string;
} | {
    type: "terminal_list";
} | {
    type: "terminal_attach";
    terminal_id: string;
    rows?: number;
    cols?: number;
    pixel_width?: number;
    pixel_height?: number;
} | {
    type: "terminal_detach";
    terminal_id: string;
};
export interface TerminalInfo {
    terminal_id: string;
    cwd: string;
    rows: number;
    cols: number;
    alive: boolean;
    exit_status?: string | null;
}
export type QueueMode = "follow_up" | "steer";
export interface QueuedMessageWire {
    id: string;
    text: string;
    attachments?: Attachment[];
    mode: QueueMode;
    created_at: number;
}
export type ProviderEventWire = {
    type: "part_start";
    part: Part;
} | {
    type: "part_delta";
    part_id: string;
    field: string;
    delta: string;
} | {
    type: "part_end";
    part_id: string;
} | {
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
} | {
    type: "retry_wait";
    attempt: number;
    max_attempts: number;
    delay_secs: number;
    reason: string;
} | {
    type: "error";
    error: MessageError;
};
export type Part = PartBase & ({
    type: "text";
    text: string;
    synthetic?: boolean;
} | {
    type: "reasoning";
    text: string;
    signature?: string;
} | {
    type: "tool_call";
    tool_name: string;
    call_id: string;
    state: ToolState;
} | {
    type: "tool_result";
    call_id: string;
    output?: string;
} | {
    type: "file";
    mime: string;
    filename?: string;
    url: string;
} | {
    type: "artifact";
    artifact_id: string;
    title: string;
    url: string;
    mode: "panel" | "inline";
    height?: number;
    source_path?: string;
    version?: number;
} | {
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
export type ToolState = {
    status: "pending";
    input: unknown;
    time: {
        start: number;
        end: number | null;
    };
} | {
    status: "running";
    input: unknown;
    output: string;
    time: {
        start: number;
        end: number | null;
    };
} | {
    status: "completed";
    input: unknown;
    output: string;
    images?: Array<{
        mime: string;
        data: string;
    }>;
    time: {
        start: number;
        end: number | null;
    };
} | {
    status: "error";
    input: unknown;
    error: string;
    time: {
        start: number;
        end: number | null;
    };
};
export type ErrorKind = "provider_auth" | "rate_limit" | "invalid_request" | "tool_exec" | "tool_timeout" | "mcp_transport" | "network" | "unknown";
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
export type SubagentOutcome = {
    type: "completed";
} | {
    type: "cancelled";
} | {
    type: "failed";
    reason: string;
};
/** Rust `SubagentOutcome` serializes externally tagged (`"completed"`, `"cancelled"`, `{ failed: { reason } }`). */
export type SubagentOutcomeWire = SubagentOutcome | "completed" | "cancelled" | {
    failed: {
        reason: string;
    };
};
export declare function normalizeSubagentOutcome(raw: unknown): SubagentOutcome;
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
    hunks: {
        old_start: number;
        old_count: number;
        new_start: number;
        new_count: number;
        lines: WorkspaceDiffLine[];
    }[];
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
export type ServerMessage = {
    type: "automation_settings";
    auto_title_enabled: boolean;
    auto_summary_enabled: boolean;
    initialized?: boolean;
} | {
    type: "auto_summary_changed";
    enabled: boolean;
} | ({
    type: "daemon_settings";
} & DaemonSettings) | ({
    type: "pairing_invite";
} & PairingInvite) | {
    type: "daemon_settings_failed";
    request_id: string;
    message: string;
} | {
    type: "remote_ready";
    scope: "observe" | "collaborate" | "control";
} | {
    type: "session_ready";
    session_id: string;
    cwd?: string;
    scratch?: boolean;
    model?: string;
    provider?: string;
    permission_mode?: string;
} | SessionOperationFailed | PromptReceipt | SubagentMessageReceipt | SessionDeletionResult | {
    type: "error";
    message: string;
} | {
    type: "provider";
    event: ProviderEventWire;
} | {
    type: "user_message";
    text: string;
    request_id?: string;
    steered?: boolean;
} | {
    type: "tool_start";
    call_id: string;
} | {
    type: "tool_end";
    call_id: string;
    success: boolean;
} | {
    type: "nested_tool_start";
    parent_call_id: string;
    call_id: string;
    tool_name: string;
    input: unknown;
} | {
    type: "nested_tool_end";
    parent_call_id: string;
    call_id: string;
    success: boolean;
    error?: string;
    output_bytes?: number;
} | {
    type: "part_updated";
    part_id: string;
    part: Part;
} | {
    type: "tool_progress";
    call_id: string;
    chunk: string;
} | {
    type: "error_event";
    message: string;
} | {
    type: "permission_request";
    request_id: string;
    tool_name: string;
    input: Record<string, unknown>;
} | {
    type: "workspace_permission_request";
    request_id: string;
    path: string;
} | {
    type: "ask_user_request";
    subagent?: SubagentQuestionSource;
    request_id: string;
    call_id: string;
    questions: Question[];
} | {
    type: "goal_proposed";
    request_id: string;
    call_id: string;
    objective: string;
} | {
    type: "subagent_start";
    parent_call_id: string;
    name: string;
    child_session_id: string;
    display_name: string | null;
} | {
    type: "subagent_status";
    parent_call_id: string;
    tool_name: string;
    message: string;
} | {
    type: "subagent_end";
    parent_call_id: string;
    child_session_id: string;
    outcome: SubagentOutcomeWire;
    manifests?: TurnManifest[];
} | {
    type: "subagent_permission_request";
    request_id: string;
    parent_call_id: string;
    tool_name: string;
    input: Record<string, unknown>;
} | {
    type: "todos_updated";
    todos: Todo[];
} | {
    type: "todo_updated";
    session_id: string;
    request_id: string;
    todos: Todo[];
} | {
    type: "todo_update_error";
    session_id: string;
    request_id: string;
    message: string;
} | {
    type: "job_update";
    job_id: string;
    command: string;
    state: string;
} | ({
    type: "session_activity_snapshot";
} & SessionActivitySnapshot) | {
    type: "slash_result";
    text: string;
} | {
    type: "request_resolved";
    request_id: string;
} | {
    type: "session_cleared";
} | {
    type: "session_list";
    sessions: SessionInfo[];
} | {
    type: "session_history";
    messages: Message[];
} | {
    type: "session_index";
    session_id: string;
    turns: TurnSummary[];
} | ({
    type: "job_output";
} & JobOutput) | ({
    type: "job_output_error";
} & JobOutputError) | {
    type: "subagent_history";
    session_id: string;
    child_session_id: string;
    request_id: string;
    messages: Message[];
    error: string | null;
} | ({
    type: "session_history_page";
} & SessionHistoryPage) | {
    type: "model_list";
    models: ModelInfo[];
} | {
    type: "mention_candidates";
    skills: MentionCandidate[];
    subagents: MentionCandidate[];
} | {
    type: "plugin_commands";
    commands: PluginSlashCommand[];
} | {
    type: "plugin_command_result";
    session_id: string;
    request_id: string;
    output?: string;
    error?: string;
} | {
    type: "plugin_panels";
    panels: PluginPanelInfo[];
} | {
    type: "plugin_panel_content";
    extension: string;
    panel_id: string;
    request_id: string;
    html?: string;
    error?: string;
} | {
    type: "plugin_panel_action_result";
    extension: string;
    panel_id: string;
    request_id: string;
    result?: unknown;
    error?: string;
} | {
    type: "plugin_panel_event";
    extension: string;
    panel_id: string;
    session_id?: string;
    payload: unknown;
} | {
    type: "plugin_panel_open";
    extension: string;
    panel_id: string;
    session_id?: string;
    title?: string;
} | {
    type: "plugin_panel_status";
    extension: string;
    panel_id: string;
    session_id?: string;
    status: string;
    badge?: string;
} | {
    type: "child_session_stream";
    session_id: string;
    child_session_id: string;
    event: ProviderEventWire;
} | {
    type: "model_switched";
    provider: string;
    model: string;
} | {
    type: "persona_list";
    personas: PersonaInfo[];
} | {
    type: "persona_switched";
    name: string;
} | {
    type: "thinking_variant_changed";
    variant?: string;
} | {
    type: "permission_mode_changed";
    mode: string;
} | {
    type: "client_attached";
    client_id: number;
    client_kind: string;
} | {
    type: "client_detached";
    client_id: number;
} | {
    type: "session_title_changed";
    session_id: string;
    title: string;
} | {
    type: "session_summary_changed";
    session_id: string;
    summary: string;
} | {
    type: "session_activity_changed";
    session_id: string;
    activity: SessionState;
    cancelled?: boolean;
} | {
    type: "session_stats_changed";
    session_id: string;
    added: number;
    removed: number;
    files_changed: number;
} | {
    type: "group_list";
    groups: GroupInfo[];
} | {
    type: "groups_changed";
    groups: GroupInfo[];
} | {
    type: "dir_listing";
    session_id?: string;
    path: string;
    entries: DirEntry[];
} | {
    type: "dir_listing_error";
    session_id: string;
    path: string;
    error: string;
} | {
    type: "filesystem_dir_listing";
    path: string;
    entries: DirEntry[];
} | {
    type: "file_preview";
    session_id?: string;
    path: string;
    content: string;
    truncated: boolean;
    language?: string;
} | {
    type: "file_preview_error";
    session_id: string;
    path: string;
    error: string;
} | {
    type: "git_status_result";
    session_id?: string;
    entries: GitEntry[];
} | {
    type: "git_status_error";
    session_id: string;
    error: string;
} | {
    type: "session_diff";
    session_id: string;
    request_id: string;
    files: WorkspaceFileDiff[];
} | {
    type: "session_diff_error";
    session_id: string;
    request_id: string;
    message: string;
} | {
    type: "fs_changed";
    session_id?: string;
    paths: string[];
} | {
    type: "session_usage_changed";
    session_id: string;
    usage: SessionUsageWire;
    context_tokens?: number | null;
} | {
    type: "session_alert";
    session_id: string;
    title: string;
    kind: AlertKind;
    detail?: string;
} | {
    type: "flagged_files_changed";
    session_id: string;
    files: FlaggedFileWire[];
} | {
    type: "session_meta_changed";
    session_id: string;
    archived: boolean;
    pinned: boolean;
    group_id?: string;
} | {
    type: "session_attention_changed";
    session_id: string;
    pending_permissions: number;
    pending_questions: number;
} | {
    type: "pong";
    version: string;
    protocol_version?: number;
    browser_focus_preflight?: boolean;
    scoped_session_failures?: boolean;
} | {
    type: "project_list";
    projects: ProjectInfo[];
} | {
    type: "browser_page_registration";
    session_id: string;
    page_instance: string;
    error: string | null;
} | {
    type: "browser_snapshot";
    snapshot: string;
    url: string;
    title: string;
    tab_id?: string;
} | {
    type: "browser_screenshot";
    data: string;
    url: string;
    tab_id?: string;
} | {
    type: "browser_state";
    open: boolean;
    url?: string;
    title?: string;
    tab_id?: string;
} | {
    type: "browser_error";
    message: string;
    tab_id?: string;
} | {
    type: "attachment_uploaded";
    request_id: string;
    id: string;
    url: string;
    mime: string;
    size: number;
} | {
    type: "attachment_data";
    request_id: string;
    id: string;
    data_base64: string;
    size: number;
} | {
    type: "file_bytes";
    request_id: string;
    session_id: string;
    path: string;
    mime: string;
    data_base64: string;
    size: number;
    error?: string;
} | {
    type: "artifact_file";
    request_id: string;
    mime: string;
    data_base64: string;
    error?: string;
} | {
    type: "session_queue_changed";
    session_id: string;
    items: QueuedMessageWire[];
} | {
    type: "session_compacting";
    session_id: string;
    active: boolean;
    removed?: number;
    summary?: string;
} | {
    type: "terminal_opened";
    terminal_id: string;
    cwd?: string | null;
    rows?: number;
    cols?: number;
} | {
    type: "terminal_output";
    terminal_id: string;
    bytes?: number[];
    data_base64?: string | null;
} | {
    type: "terminal_list";
    terminals: TerminalInfo[];
} | {
    type: "terminal_exited";
    terminal_id: string;
    status: string;
} | {
    type: "terminal_error";
    terminal_id?: string | null;
    message: string;
};
export interface MewWebSocket {
    send(data: string): void;
    close(code?: number, reason?: string): void;
    addEventListener(type: "open", listener: () => void): void;
    addEventListener(type: "close", listener: (ev: {
        code: number;
        reason: string;
    }) => void): void;
    addEventListener(type: "error", listener: (ev: unknown) => void): void;
    addEventListener(type: "message", listener: (ev: {
        data: string;
    }) => void): void;
    removeEventListener(type: string, listener: (...args: unknown[]) => void): void;
}
export type SocketFactory = (url: string) => MewWebSocket;
export interface MewClientEvents {
    "automation-settings": (data: {
        auto_title_enabled: boolean;
        auto_summary_enabled: boolean;
        initialized?: boolean;
    }) => void;
    "auto-summary-changed": (data: {
        enabled: boolean;
    }) => void;
    "daemon-settings": (data: DaemonSettings) => void;
    "pairing-invite": (data: PairingInvite) => void;
    "daemon-settings-failed": (data: {
        request_id: string;
        message: string;
    }) => void;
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
    "user-message": (data: {
        text: string;
        request_id?: string;
        steered?: boolean;
    }) => void;
    "tool-start": (data: {
        call_id: string;
    }) => void;
    "tool-end": (data: {
        call_id: string;
        success: boolean;
    }) => void;
    "nested-tool-start": (data: {
        parent_call_id: string;
        call_id: string;
        tool_name: string;
        input: unknown;
    }) => void;
    "nested-tool-end": (data: {
        parent_call_id: string;
        call_id: string;
        success: boolean;
        error?: string;
        output_bytes?: number;
    }) => void;
    "part-updated": (data: {
        part_id: string;
        part: Part;
    }) => void;
    "tool-progress": (data: {
        call_id: string;
        chunk: string;
    }) => void;
    "permission-request": (data: {
        request_id: string;
        tool_name: string;
        input: Record<string, unknown>;
        parent_call_id?: string;
    }, respond: (decision: PermissionDecision) => void) => void;
    "workspace-permission-request": (data: {
        request_id: string;
        path: string;
    }, respond: (decision: PermissionDecision) => void) => void;
    "ask-user-request": (data: {
        subagent?: SubagentQuestionSource;
        request_id: string;
        call_id: string;
        questions: Question[];
    }) => void;
    "goal-proposed": (data: {
        request_id: string;
        call_id: string;
        objective: string;
    }) => void;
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
    "todo-updated": (data: {
        session_id: string;
        request_id: string;
        todos: Todo[];
    }) => void;
    "todo-update-error": (data: {
        session_id: string;
        request_id: string;
        message: string;
    }) => void;
    "todos-updated": (data: {
        todos: Todo[];
    }) => void;
    "job-update": (data: {
        job_id: string;
        command: string;
        state: string;
    }) => void;
    "session-activity-snapshot": (data: SessionActivitySnapshot) => void;
    "slash-result": (data: {
        text: string;
    }) => void;
    "request-resolved": (data: {
        request_id: string;
    }) => void;
    "session-cleared": () => void;
    "session-list": (data: {
        sessions: SessionInfo[];
    }) => void;
    "session-history": (data: {
        messages: Message[];
    }) => void;
    "session-history-page": (page: SessionHistoryPage) => void;
    "session-index": (data: {
        session_id: string;
        turns: TurnSummary[];
    }) => void;
    "job-output": (data: JobOutput) => void;
    "job-output-error": (data: JobOutputError) => void;
    "subagent-history": (data: {
        session_id: string;
        child_session_id: string;
        request_id: string;
        messages: Message[];
        error: string | null;
    }) => void;
    "subagent-message-receipt": (receipt: SubagentMessageReceipt) => void;
    "model-list": (data: {
        models: ModelInfo[];
    }) => void;
    "mention-candidates": (data: {
        skills: MentionCandidate[];
        subagents: MentionCandidate[];
    }) => void;
    "plugin-commands": (data: {
        commands: PluginSlashCommand[];
    }) => void;
    "plugin-command-result": (data: {
        session_id: string;
        request_id: string;
        output: string | null;
        error: string | null;
    }) => void;
    "plugin-panels": (data: {
        panels: PluginPanelInfo[];
    }) => void;
    "plugin-panel-content": (data: {
        extension: string;
        panel_id: string;
        request_id: string;
        html: string | null;
        error: string | null;
    }) => void;
    "plugin-panel-action-result": (data: {
        extension: string;
        panel_id: string;
        request_id: string;
        result: unknown;
        error: string | null;
    }) => void;
    "plugin-panel-event": (data: {
        extension: string;
        panel_id: string;
        session_id: string | null;
        payload: unknown;
    }) => void;
    "plugin-panel-open": (data: {
        extension: string;
        panel_id: string;
        session_id: string | null;
        title: string | null;
    }) => void;
    "plugin-panel-status": (data: {
        extension: string;
        panel_id: string;
        session_id: string | null;
        status: string;
        badge: string | null;
    }) => void;
    "child-session-stream": (data: {
        session_id: string;
        child_session_id: string;
        event: ProviderEventWire;
    }) => void;
    "model-switched": (data: {
        provider: string;
        model: string;
    }) => void;
    "persona-list": (data: {
        personas: PersonaInfo[];
    }) => void;
    "persona-switched": (data: {
        name: string;
    }) => void;
    "thinking-variant-changed": (data: {
        variant: string | null;
    }) => void;
    "permission-mode-changed": (data: {
        mode: string;
    }) => void;
    "client-attached": (data: {
        client_id: number;
        client_kind: string;
    }) => void;
    "client-detached": (data: {
        client_id: number;
    }) => void;
    "session-title-changed": (data: {
        session_id: string;
        title: string;
    }) => void;
    "session-summary-changed": (data: {
        session_id: string;
        summary: string;
    }) => void;
    "session-activity-changed": (data: {
        session_id: string;
        activity: SessionState;
        cancelled?: boolean;
    }) => void;
    "session-stats-changed": (data: {
        session_id: string;
        added: number;
        removed: number;
        files_changed: number;
    }) => void;
    "group-list": (data: {
        groups: GroupInfo[];
    }) => void;
    "groups-changed": (data: {
        groups: GroupInfo[];
    }) => void;
    "dir-listing": (data: {
        session_id?: string;
        path: string;
        entries: DirEntry[];
        error?: string;
    }) => void;
    "filesystem-dir-listing": (data: {
        path: string;
        entries: DirEntry[];
    }) => void;
    "file-preview": (data: {
        session_id?: string;
        path: string;
        content: string;
        truncated: boolean;
        language?: string;
        error?: string;
    }) => void;
    "session-diff": (data: {
        session_id: string;
        request_id: string;
        files: WorkspaceFileDiff[];
    }) => void;
    "session-diff-error": (data: {
        session_id: string;
        request_id: string;
        message: string;
    }) => void;
    "git-status-result": (data: {
        session_id?: string;
        entries: GitEntry[];
        error?: string;
    }) => void;
    "fs-changed": (data: {
        session_id?: string;
        paths: string[];
    }) => void;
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
    "flagged-files-changed": (data: {
        session_id: string;
        files: FlaggedFileWire[];
    }) => void;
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
    errorMessage: (data: {
        message: string;
    }) => void;
    errorEvent: (data: {
        message: string;
    }) => void;
    pong: (data: {
        version: string;
        protocol_version: number;
        browser_focus_preflight: boolean;
    }) => void;
    "project-list": (data: {
        projects: ProjectInfo[];
    }) => void;
    "browser-page-registration": (data: {
        session_id: string;
        page_instance: string;
        error: string | null;
    }) => void;
    "browser-snapshot": (data: {
        snapshot: string;
        url: string;
        title: string;
        tabId?: string;
    }) => void;
    "browser-screenshot": (data: {
        data: string;
        url: string;
        tabId?: string;
    }) => void;
    "browser-state": (data: {
        open: boolean;
        url?: string;
        title?: string;
        tabId?: string;
    }) => void;
    "browser-error": (data: {
        message: string;
        tabId?: string;
    }) => void;
    "attachment-uploaded": (data: {
        request_id: string;
        id: string;
        url: string;
        mime: string;
        size: number;
    }) => void;
    "attachment-data": (data: {
        request_id: string;
        id: string;
        data_base64: string;
        size: number;
    }) => void;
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
    "session-queue-changed": (data: {
        session_id: string;
        items: QueuedMessageWire[];
    }) => void;
    "session-compacting": (data: {
        session_id: string;
        active: boolean;
        removed?: number;
        summary?: string;
    }) => void;
    "remote-ready": (data: {
        scope: "observe" | "collaborate" | "control";
    }) => void;
    "terminal-opened": (data: {
        terminal_id: string;
        cwd?: string | null;
        rows?: number;
        cols?: number;
    }) => void;
    "terminal-output": (data: {
        terminal_id: string;
        bytes: number[];
    }) => void;
    "terminal-list": (data: {
        terminals: TerminalInfo[];
    }) => void;
    "terminal-exited": (data: {
        terminal_id: string;
        status: string;
    }) => void;
    "terminal-error": (data: {
        terminal_id: string | null;
        message: string;
    }) => void;
}
export type MewEventName = keyof MewClientEvents;
export interface MewClientOptions {
    /** Override how the WebSocket is constructed (e.g. inject `ws` in Node). */
    socketFactory?: SocketFactory;
    /** If true, log every wire message to the console. Useful for debugging. */
    debug?: boolean;
    /** Client identity used for capability-gated daemon features. */
    clientKind?: "web" | "desktop" | "remote";
    /** Pairing credentials for a client connecting to an explicit remote daemon. */
    remoteAuth?: {
        token: string;
        deviceName: string;
    };
}
/**
 * Client for the mew daemon wire protocol. One client == one connection ==
 * one session. To run multiple sessions concurrently, create multiple
 * `MewClient` instances.
 */
export declare class MewClient {
    private readonly url;
    private readonly socketFactory;
    private readonly debug;
    private readonly clientKind;
    private readonly remoteAuth?;
    private ws;
    private listeners;
    /** Promise resolved when the WebSocket opens. */
    private openPromise;
    private connectionLifetime;
    private protocolVersion;
    private sessionId;
    private confirmedSessions;
    private childStreamSubscriptions;
    private browserFocusPreflight;
    /** Messages currently projected from the most recent history pages. */
    private sessionHistoryMessages;
    /** SessionReady has no request ID, so lifecycle requests share a queue. */
    private sessionCommandTail;
    private pendingSessionCommands;
    private scopedSessionFailures;
    private pendingPrompts;
    constructor(url: string, opts?: MewClientOptions);
    /** Open the WebSocket connection. Idempotent. */
    connect(): Promise<void>;
    /** Close the current socket and discard its attachment confirmations. */
    disconnect(code?: number, reason?: string): void;
    private endConnection;
    isConnected(): boolean;
    hasConfirmedSession(sessionId: string): boolean;
    /** Commands for the active session need its current socket's confirmation. */
    isSessionAttached(sessionId: string): boolean;
    /** True once the active attachment has no queued or in-flight lifecycle work. */
    isSessionStable(sessionId: string): boolean;
    private requestSession;
    /** Send `new_session`. Resolves with the daemon-assigned session id. */
    newSession(cwd?: string | null, options?: {
        scratch?: boolean;
    }): Promise<string>;
    /** Send `prompt`. Streaming events are emitted via the registered handlers. */
    prompt(text: string, attachments?: Attachment[]): void;
    /** Resolve only when the daemon accepts the prompt in the specified session. */
    submitPrompt(sessionId: string, text: string, attachments?: Attachment[]): Promise<void>;
    /** Compare and save one todo; resolve only after the daemon confirms it. */
    updateTodo(sessionId: string, edit: TodoEdit): Promise<Todo[]>;
    /** Send `cancel` to abort the current turn. */
    cancel(): void;
    /** Inject guidance into the running turn's next request (steer the LLM).
     *  If no turn is running, it is picked up by the next turn. */
    guide(text: string): void;
    /**
     * Send a slash command (e.g. `/clear`, `/compact`). Returns the
     * `slash_result.text` if the daemon produces one.
     */
    slashCommand(command: string): Promise<string | null>;
    /** Respond to a `permission_request`. The callback in `on("permission-request", ...)` calls this. */
    respondToPermission(request_id: string, decision: PermissionDecision): void;
    /** Respond to an `ask_user_request`. The UI calls this after the user
     *  submits answers to the questions. */
    respondToAskUser(request_id: string, answers: string[]): void;
    /** Close one question while leaving the parent turn and other questions active. */
    cancelAskUser(request_id: string): void;
    /** Accept or reject a proposed goal using its original request ID. */
    respondToGoal(request_id: string, accepted: boolean): void;
    /** Attach to an existing session (active or idle). If the session is idle,
     *  the daemon loads its persisted history from disk and sends a
     *  `session-history` event. Resolves with the session id. */
    attachSession(session_id: string): Promise<string>;
    /** Request older messages for the attached session using the cursor from a
     *  previous history page. */
    loadSessionHistory(session_id: string, before: number, limit?: number): void;
    /** Request the whole-session turn index for the attached session. The
     *  daemon replies with a `session-index` event. */
    loadSessionIndex(session_id: string): void;
    /** Read the next bounded UTF-8 chunk from a session-owned job. */
    readJobOutput(session_id: string, job_id: string, request_id: string, offset: number): void;
    /** Request a recorded child transcript without changing the attached session. */
    readSubagentHistory(session_id: string, child_session_id: string, request_id: string): void;
    /** Send guidance to a running child of the attached conversation. */
    guideSubagent(sessionId: string, childSessionId: string, text: string, requestId?: string): Promise<SubagentMessageReceipt>;
    /** Read a receipt without sending new guidance. */
    readSubagentMessageReceipt(sessionId: string, childSessionId: string, requestId: string): Promise<SubagentMessageReceipt>;
    private requestSubagentReceipt;
    private awaitEvent;
    /** List all sessions known to the daemon (active + persisted idle).
     *  The daemon responds with a `session-list` event. */
    listSessions(): Promise<SessionInfo[]>;
    /** Delete a session from disk and remove it from the active list. */
    deleteSession(session_id: string): void;
    /** Delete a conversation and wait for its matching daemon confirmation. */
    deleteSessionConfirmed(sessionId: string): Promise<void>;
    /** Rename a session (set a custom title). Persists to disk and broadcasts. */
    renameSession(session_id: string, title: string): void;
    /** Enable or disable auto-generated session titles. */
    setAutoTitle(enabled: boolean): void;
    readAutomationSettings(): void;
    migrateAutomationSettings(title: boolean | null, summary: boolean | null): void;
    readDaemonSettings(requestId: string): void;
    saveSessionDefaults(sessionId: string, requestId: string): void;
    resetSessionDefaults(requestId: string): void;
    revokeDevice(deviceId: string, requestId: string): void;
    setRemoteAccess(enabled: boolean, requestId: string): void;
    setWebSearchSettings(settings: {
        enabled?: boolean;
        provider?: string;
    }, requestId: string): void;
    setRouterTiers(tiers: {
        provider: string;
        nano: string;
        micro: string;
        deci: string;
    }, requestId: string): void;
    createPairingInvite(requestId: string, options?: {
        scope?: "observe" | "collaborate" | "control";
        ttlSecs?: number;
    }): void;
    setAutoSummary(enabled: boolean): void;
    /** List available models from all configured providers. */
    listModels(): Promise<ModelInfo[]>;
    /** List skill and subagent definitions for the inline @ picker. */
    listMentionCandidates(): Promise<{
        skills: MentionCandidate[];
        subagents: MentionCandidate[];
    }>;
    /** List dynamically registered plugin slash commands. */
    listPluginCommands(): Promise<PluginSlashCommand[]>;
    private awaitMatchingEvent;
    /** Execute a plugin-registered slash command in the given session context. */
    executePluginCommand(sessionId: string, name: string, args: string, requestId?: string): Promise<string>;
    /** List sandboxed HTML UI panels declared by enabled extensions. */
    listPluginPanels(): Promise<PluginPanelInfo[]>;
    /** Read the HTML entry file for an extension UI panel. */
    readPluginPanel(extension: string, panelId: string, requestId?: string): Promise<string>;
    /** Forward an action payload from a panel iframe to its owning extension. */
    sendPluginPanelAction(extension: string, panelId: string, sessionId: string, payload: unknown, requestId?: string): Promise<unknown>;
    /** Subscribe or unsubscribe to live per-token events from a persistent child session.
     * Ref-counted per `(sessionId, childSessionId)` so overlapping views (e.g. a panel
     * and a child tab) do not cancel each other's stream prematurely. */
    subscribeChildSession(sessionId: string, childSessionId: string, subscribe: boolean): void;
    /** Send a direct follow-up prompt to a persistent child session owned by `sessionId`. */
    promptChildSession(sessionId: string, childSessionId: string, text: string, requestId?: string): Promise<void>;
    /** Switch the active session to a different model. Resolves when the
     *  daemon confirms via `model-switched`. */
    switchModel(provider: string, model: string): Promise<{
        provider: string;
        model: string;
    }>;
    /** List available personas for the active session. Resolves when the
     *  daemon replies with `persona-list`. */
    listPersonas(): Promise<PersonaInfo[]>;
    /** Switch the active session to a different persona. Fire-and-forget:
     *  the store is updated when the daemon confirms via `persona-switched`
     *  (handled by the bridge), so the caller doesn't need to await. */
    switchPersona(name: string): void;
    /** Set or clear the thinking/reasoning variant. Pass empty string or
     *  "none" to disable. Numeric token budgets ride this call as the string
     *  convention `"budget:<n>"` (e.g. `"budget:8192"`); use
     *  `setThinkingBudget` for that. Resolves when the daemon confirms via
     *  `thinking-variant-changed`. Returns the resolved variant name, or
     *  null if thinking was disabled. */
    setThinkingVariant(variant: string): Promise<string | null>;
    /** Set a numeric token budget for thinking via `setThinkingVariant`
     *  (`"budget:<n>"`). Only valid for models that declare a
     *  `thinking_budget` range. */
    setThinkingBudget(tokens: number): Promise<string | null>;
    /** Set the permission mode for the active session. Mode is one of:
     *  "standard", "permissive", "auto", "auto_plus", "dangerous".
     *  Resolves when the daemon confirms via `permission-mode-changed`. */
    setPermissionMode(mode: string): Promise<string | null>;
    createGroup(name: string, color?: string): void;
    updateGroup(groupId: string, opts: {
        name?: string;
        color?: string | null;
        order?: number;
    }): void;
    deleteGroup(groupId: string): void;
    assignSessionGroup(sessionId: string, groupId: string | null, position?: number): void;
    archiveSession(sessionId: string, archived: boolean): void;
    pinSession(sessionId: string, pinned: boolean): void;
    /** Regenerate the session title from the first user message via LLM.
     *  The daemon broadcasts `session-title-changed` when done. */
    regenerateTitle(sessionId: string): void;
    listDir(sessionId: string, path?: string): void;
    listFilesystemDir(path?: string): void;
    readFilePreview(sessionId: string, path: string, maxBytes?: number): void;
    gitStatus(sessionId: string): void;
    readSessionDiff(sessionId: string, requestId: string, path: string): void;
    watchWorkspace(sessionId: string, enabled: boolean): void;
    openPath(sessionId: string, path: string): void;
    unflagFile(sessionId: string, path: string): void;
    /** Ping the daemon; resolves with the daemon version once a pong arrives. */
    ping(): Promise<string>;
    /** Upload an attachment blob to the daemon's content-addressed store. */
    uploadAttachment(dataBase64: string, mime: string, filename?: string): Promise<{
        id: string;
        url: string;
        mime: string;
        size: number;
    }>;
    /** Fetch an attachment blob by content ID from the daemon's blob store. */
    getAttachment(id: string): Promise<{
        id: string;
        data_base64: string;
        size: number;
    }>;
    /** Enqueue a follow-up or steer interruption message on a session. */
    enqueueMessage(sessionId: string, text: string, mode?: QueueMode, attachments?: Attachment[]): void;
    /** Update text or promote mode on a queued message. */
    updateQueuedMessage(sessionId: string, id: string, patch: {
        text?: string;
        mode?: QueueMode;
    }): void;
    /** Remove a pending queued message before it runs. */
    removeQueuedMessage(sessionId: string, id: string): void;
    /** List known projects (recent session cwds). */
    listProjects(): void;
    registerBrowserPage(sessionId: string, pageInstance: string, cdpEndpoint: string, targetId: string, focusUrl?: string): Promise<void>;
    unregisterBrowserPage(sessionId: string, pageInstance: string): Promise<void>;
    private browserPageRequest;
    browserOpen(url: string, tabId?: string): void;
    browserSnapshot(tabId?: string): void;
    browserScreenshot(annotate?: boolean, tabId?: string): void;
    browserClick(selector: string, tabId?: string): void;
    browserFill(selector: string, text: string, tabId?: string): void;
    browserPress(key: string, tabId?: string): void;
    browserClose(tabId?: string): void;
    terminalOpen(rows: number, cols: number, options?: {
        pixelWidth?: number;
        pixelHeight?: number;
        cwd?: string;
    }): void;
    terminalList(): void;
    terminalAttach(terminalId: string, options?: {
        rows?: number;
        cols?: number;
        pixelWidth?: number;
        pixelHeight?: number;
    }): void;
    terminalDetach(terminalId: string): void;
    terminalInput(terminalId: string, bytes: Uint8Array | number[]): void;
    terminalResize(terminalId: string, rows: number, cols: number, options?: {
        pixelWidth?: number;
        pixelHeight?: number;
    }): void;
    terminalClose(terminalId: string): void;
    on<E extends MewEventName>(event: E, cb: MewClientEvents[E]): void;
    off<E extends MewEventName>(event: E, cb: MewClientEvents[E]): void;
    private emit;
    private dispatch;
    private send;
    /** Return the last confirmed session ID, which can outlive its connection. */
    getSessionId(): string | null;
}
export {};
//# sourceMappingURL=index.d.ts.map