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
function encodeTerminalBytesBase64(bytes) {
    const chunkSize = 0x8000;
    let binary = "";
    for (let i = 0; i < bytes.length; i += chunkSize) {
        binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
    }
    return btoa(binary);
}
function decodeTerminalBytesBase64(encoded) {
    const binary = atob(encoded);
    const out = new Array(binary.length);
    for (let i = 0; i < binary.length; i++) {
        out[i] = binary.charCodeAt(i);
    }
    return out;
}
export function normalizeSubagentOutcome(raw) {
    if (raw === "completed")
        return { type: "completed" };
    if (raw === "cancelled")
        return { type: "cancelled" };
    if (raw && typeof raw === "object") {
        const obj = raw;
        if (obj.type === "completed")
            return { type: "completed" };
        if (obj.type === "cancelled")
            return { type: "cancelled" };
        if (obj.type === "failed") {
            return { type: "failed", reason: typeof obj.reason === "string" ? obj.reason : "Subagent failed." };
        }
        if (obj.failed && typeof obj.failed === "object") {
            const reason = obj.failed.reason;
            return { type: "failed", reason: typeof reason === "string" ? reason : "Subagent failed." };
        }
    }
    return { type: "failed", reason: "Unknown subagent outcome." };
}
const defaultSocketFactory = (url) => {
    if (typeof WebSocket === "undefined") {
        throw new Error("No WebSocket implementation available. In Node, pass `socketFactory` using the `ws` package.");
    }
    return new WebSocket(url);
};
/**
 * Client for the mew daemon wire protocol. One client == one connection ==
 * one session. To run multiple sessions concurrently, create multiple
 * `MewClient` instances.
 */
export class MewClient {
    url;
    socketFactory;
    debug;
    clientKind;
    remoteAuth;
    ws = null;
    listeners = new Map();
    /** Promise resolved when the WebSocket opens. */
    openPromise = null;
    connectionLifetime = null;
    protocolVersion = 0;
    sessionId = null;
    confirmedSessions = new Set();
    childStreamSubscriptions = new Map();
    browserFocusPreflight = null;
    /** Messages currently projected from the most recent history pages. */
    sessionHistoryMessages = [];
    /** SessionReady has no request ID, so lifecycle requests share a queue. */
    sessionCommandTail = Promise.resolve();
    pendingSessionCommands = 0;
    scopedSessionFailures = false;
    pendingPrompts = new Map();
    constructor(url, opts = {}) {
        this.url = url;
        this.socketFactory = opts.socketFactory ?? defaultSocketFactory;
        this.debug = opts.debug ?? false;
        this.clientKind = opts.clientKind ?? "web";
        this.remoteAuth = opts.remoteAuth;
    }
    /** Open the WebSocket connection. Idempotent. */
    connect() {
        if (this.openPromise)
            return this.openPromise;
        let ws;
        try {
            ws = this.socketFactory(this.url);
        }
        catch (error) {
            return Promise.reject(error);
        }
        const lifetime = new AbortController();
        this.ws = ws;
        this.connectionLifetime = lifetime;
        this.openPromise = new Promise((resolve, reject) => {
            const cleanup = () => {
                clearTimeout(timeout);
                this.off("remote-ready", onReady);
                this.off("errorMessage", onRemoteError);
                lifetime.signal.removeEventListener("abort", onDisconnected);
            };
            const onReady = () => { cleanup(); resolve(); };
            const onRemoteError = (message) => {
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
                if (this.ws !== ws)
                    return;
                if (this.debug)
                    console.debug("[mew] open");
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
                if (this.ws !== ws)
                    return;
                try {
                    const msg = JSON.parse(ev.data);
                    if (this.debug)
                        console.debug("[mew] <-", msg);
                    this.dispatch(msg);
                }
                catch (e) {
                    this.emit("error", e);
                }
            });
            ws.addEventListener("close", (ev) => {
                if (this.debug)
                    console.debug("[mew] close", ev);
                if (!this.endConnection(ws, `The daemon disconnected (${ev.code} ${ev.reason}).`))
                    return;
                this.emit("close", ev.code, ev.reason);
            });
            ws.addEventListener("error", (ev) => {
                if (this.debug)
                    console.debug("[mew] error", ev);
                if (!this.endConnection(ws, "The daemon connection failed."))
                    return;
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
        if (!socket || !this.endConnection(socket, "The daemon disconnected."))
            return;
        socket.close(code, reason);
        this.emit("close", code, reason);
    }
    endConnection(socket, message) {
        if (this.ws !== socket)
            return false;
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
        if (wasSwitching)
            this.emit("session-command-state");
        return true;
    }
    isConnected() {
        return this.ws !== null;
    }
    hasConfirmedSession(sessionId) {
        return this.confirmedSessions.has(sessionId);
    }
    /** Commands for the active session need its current socket's confirmation. */
    isSessionAttached(sessionId) {
        return this.sessionId === sessionId && this.hasConfirmedSession(sessionId);
    }
    /** True once the active attachment has no queued or in-flight lifecycle work. */
    isSessionStable(sessionId) {
        return this.pendingSessionCommands === 0 && this.isSessionAttached(sessionId);
    }
    requestSession(message) {
        const connecting = this.connect();
        const signal = this.connectionLifetime?.signal;
        if (!signal)
            return connecting.then(() => { throw new Error("No daemon connection."); });
        const wasIdle = this.pendingSessionCommands++ === 0;
        const run = this.sessionCommandTail.then(async () => {
            await connecting;
            signal.throwIfAborted();
            const sessionId = message.type === "attach_session" ? message.session_id : null;
            if (sessionId !== null && this.isSessionAttached(sessionId))
                return sessionId;
            return new Promise((resolve, reject) => {
                const cleanup = () => {
                    clearTimeout(timeout);
                    signal.removeEventListener("abort", onDisconnect);
                    this.off("session-ready", onReady);
                    this.off("session-operation-failed", onFailure);
                    this.off("errorMessage", onLegacyError);
                };
                const fail = (error) => { cleanup(); reject(error); };
                const onReady = (data) => {
                    if (sessionId !== null && data.session_id !== sessionId)
                        return;
                    cleanup();
                    resolve(data.session_id);
                };
                const onFailure = (data) => {
                    if (data.operation !== (sessionId === null ? "create" : "attach") || data.session_id !== sessionId)
                        return;
                    fail(new Error(data.message));
                };
                const onLegacyError = ({ message }) => {
                    if (!this.scopedSessionFailures)
                        fail(new Error(message));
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
                try {
                    this.send(message);
                }
                catch (error) {
                    fail(error);
                }
            });
        }).finally(() => {
            if (this.connectionLifetime?.signal !== signal)
                return;
            if (--this.pendingSessionCommands === 0)
                this.emit("session-command-state");
        });
        this.sessionCommandTail = run.then(() => undefined, () => undefined);
        if (wasIdle)
            this.emit("session-command-state");
        return run;
    }
    /** Send `new_session`. Resolves with the daemon-assigned session id. */
    newSession(cwd = null, options) {
        const msg = {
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
    prompt(text, attachments = []) {
        this.send({ type: "prompt", text, attachments });
    }
    /** Resolve only when the daemon accepts the prompt in the specified session. */
    async submitPrompt(sessionId, text, attachments = []) {
        const socket = this.ws;
        if (!socket || !this.isSessionAttached(sessionId))
            throw new Error("This conversation is not attached to the daemon.");
        if (this.protocolVersion < 3)
            throw new Error("Update the daemon to enable confirmed prompt submission.");
        if (this.pendingPrompts.has(sessionId))
            throw new Error("This conversation is already awaiting a prompt receipt.");
        const requestId = crypto.randomUUID();
        return new Promise((resolve, reject) => {
            const finish = (status, message) => {
                this.pendingPrompts.delete(sessionId);
                clearTimeout(pending.timeout);
                if (status === "accepted")
                    resolve();
                else
                    reject(new Error(message ?? (status === "unknown"
                        ? "Submission could not be confirmed. Check the conversation before retrying."
                        : "The daemon rejected the prompt.")));
            };
            const pending = { requestId, socket, finish, timeout: setTimeout(() => finish("unknown"), 15000) };
            this.pendingPrompts.set(sessionId, pending);
            try {
                this.send({ type: "submit_prompt", session_id: sessionId, request_id: requestId, text, attachments });
            }
            catch (error) {
                finish("rejected", error instanceof Error ? error.message : undefined);
            }
        });
    }
    /** Compare and save one todo; resolve only after the daemon confirms it. */
    updateTodo(sessionId, edit) {
        const requestId = crypto.randomUUID();
        return new Promise((resolve, reject) => {
            const cleanup = () => {
                clearTimeout(timer);
                this.off("todo-updated", onSaved);
                this.off("todo-update-error", onError);
                this.off("close", onClose);
            };
            const onSaved = (data) => {
                if (data.session_id !== sessionId || data.request_id !== requestId)
                    return;
                cleanup();
                resolve(data.todos);
            };
            const onError = (data) => {
                if (data.session_id !== sessionId || data.request_id !== requestId)
                    return;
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
            }
            catch (error) {
                cleanup();
                reject(error);
            }
        });
    }
    /** Send `cancel` to abort the current turn. */
    cancel() {
        this.send({ type: "cancel" });
    }
    /** Inject guidance into the running turn's next request (steer the LLM).
     *  If no turn is running, it is picked up by the next turn. */
    guide(text) {
        this.send({ type: "guide", text });
    }
    /**
     * Send a slash command (e.g. `/clear`, `/compact`). Returns the
     * `slash_result.text` if the daemon produces one.
     */
    slashCommand(command) {
        const signal = this.connectionLifetime?.signal;
        return new Promise((resolve, reject) => {
            const cleanup = () => {
                clearTimeout(timer);
                signal?.removeEventListener("abort", onClose);
                this.off("slash-result", onResult);
            };
            const onResult = (data) => {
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
            }
            catch (error) {
                cleanup();
                reject(error);
            }
        });
    }
    /** Respond to a `permission_request`. The callback in `on("permission-request", ...)` calls this. */
    respondToPermission(request_id, decision) {
        this.send({ type: "permission_response", request_id, decision });
    }
    /** Respond to an `ask_user_request`. The UI calls this after the user
     *  submits answers to the questions. */
    respondToAskUser(request_id, answers) {
        this.send({ type: "ask_user_response", request_id, answers });
    }
    /** Close one question while leaving the parent turn and other questions active. */
    cancelAskUser(request_id) {
        this.send({ type: "ask_user_response", request_id, answers: [], cancelled: true });
    }
    /** Accept or reject a proposed goal using its original request ID. */
    respondToGoal(request_id, accepted) {
        this.send({ type: "goal_response", request_id, accepted });
    }
    /** Attach to an existing session (active or idle). If the session is idle,
     *  the daemon loads its persisted history from disk and sends a
     *  `session-history` event. Resolves with the session id. */
    attachSession(session_id) {
        return this.requestSession({ type: "attach_session", session_id, client_kind: this.clientKind });
    }
    /** Request older messages for the attached session using the cursor from a
     *  previous history page. */
    loadSessionHistory(session_id, before, limit) {
        this.send({ type: "load_session_history", session_id, before, limit });
    }
    /** Request the whole-session turn index for the attached session. The
     *  daemon replies with a `session-index` event. */
    loadSessionIndex(session_id) {
        this.send({ type: "load_session_index", session_id });
    }
    /** Read the next bounded UTF-8 chunk from a session-owned job. */
    readJobOutput(session_id, job_id, request_id, offset) {
        this.send({ type: "read_job_output", session_id, job_id, request_id, offset });
    }
    /** Request a recorded child transcript without changing the attached session. */
    readSubagentHistory(session_id, child_session_id, request_id) {
        this.send({ type: "read_subagent_history", session_id, child_session_id, request_id });
    }
    /** Send guidance to a running child of the attached conversation. */
    async guideSubagent(sessionId, childSessionId, text, requestId = crypto.randomUUID()) {
        if (!text.trim())
            throw new Error("Write a message before sending guidance.");
        return this.requestSubagentReceipt({ type: "guide_subagent", session_id: sessionId, child_session_id: childSessionId, request_id: requestId, text });
    }
    /** Read a receipt without sending new guidance. */
    readSubagentMessageReceipt(sessionId, childSessionId, requestId) {
        return this.requestSubagentReceipt({ type: "read_subagent_message_receipt", session_id: sessionId, child_session_id: childSessionId, request_id: requestId });
    }
    async requestSubagentReceipt(message) {
        const { session_id, child_session_id, request_id } = message;
        if (!this.isSessionAttached(session_id))
            throw new Error("The parent conversation is not attached.");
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
            const onReceipt = (receipt) => {
                if (receipt.session_id !== session_id || receipt.child_session_id !== child_session_id || receipt.request_id !== request_id)
                    return;
                cleanup();
                resolve(receipt);
            };
            const timeout = setTimeout(unconfirmed, 10000);
            signal?.addEventListener("abort", unconfirmed, { once: true });
            this.on("subagent-message-receipt", onReceipt);
            try {
                this.send(message);
            }
            catch (error) {
                cleanup();
                reject(error);
            }
        });
    }
    awaitEvent(event, message, select) {
        const signal = this.connectionLifetime?.signal;
        return new Promise((resolve, reject) => {
            const cleanup = () => {
                clearTimeout(timer);
                signal?.removeEventListener("abort", onAbort);
                this.off(event, listener);
            };
            const listener = ((...args) => {
                cleanup();
                resolve(select(...args));
            });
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
            }
            catch (error) {
                cleanup();
                reject(error);
            }
        });
    }
    /** List all sessions known to the daemon (active + persisted idle).
     *  The daemon responds with a `session-list` event. */
    listSessions() {
        return this.awaitEvent("session-list", { type: "list_sessions" }, (data) => data.sessions);
    }
    /** Delete a session from disk and remove it from the active list. */
    deleteSession(session_id) {
        this.send({ type: "delete_session", session_id });
    }
    /** Delete a conversation and wait for its matching daemon confirmation. */
    deleteSessionConfirmed(sessionId) {
        const requestId = crypto.randomUUID();
        const signal = this.connectionLifetime?.signal;
        return new Promise((resolve, reject) => {
            const cleanup = () => {
                clearTimeout(timeout);
                signal?.removeEventListener("abort", onDisconnect);
                this.off("session-deletion-result", onReply);
            };
            const fail = (error) => { cleanup(); reject(error); };
            const unconfirmed = () => fail(new Error("Deletion could not be confirmed. Refresh sessions before retrying."));
            const onDisconnect = () => unconfirmed();
            const onReply = (result) => {
                if (result.session_id !== sessionId || result.request_id !== requestId)
                    return;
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
            try {
                this.send({ type: "delete_session_confirmed", session_id: sessionId, request_id: requestId });
            }
            catch (error) {
                fail(error);
            }
        });
    }
    /** Rename a session (set a custom title). Persists to disk and broadcasts. */
    renameSession(session_id, title) {
        this.send({ type: "rename_session", session_id, title });
    }
    /** Enable or disable auto-generated session titles. */
    setAutoTitle(enabled) {
        this.send({ type: "set_auto_title", enabled });
    }
    readAutomationSettings() {
        this.send({ type: "read_automation_settings" });
    }
    migrateAutomationSettings(title, summary) {
        this.send({ type: "migrate_automation_settings", auto_title_enabled: title, auto_summary_enabled: summary });
    }
    readDaemonSettings(requestId) {
        this.send({ type: "read_daemon_settings", request_id: requestId });
    }
    saveSessionDefaults(sessionId, requestId) {
        this.send({ type: "save_session_defaults", session_id: sessionId, request_id: requestId });
    }
    resetSessionDefaults(requestId) {
        this.send({ type: "reset_session_defaults", request_id: requestId });
    }
    revokeDevice(deviceId, requestId) {
        this.send({ type: "revoke_device", device_id: deviceId, request_id: requestId });
    }
    setRemoteAccess(enabled, requestId) {
        this.send({ type: "set_remote_access", enabled, request_id: requestId });
    }
    setWebSearchSettings(settings, requestId) {
        this.send({ type: "set_web_search_settings", ...settings, request_id: requestId });
    }
    setRouterTiers(tiers, requestId) {
        this.send({ type: "set_router_tiers", ...tiers, request_id: requestId });
    }
    createPairingInvite(requestId, options) {
        this.send({
            type: "create_pairing_invite",
            request_id: requestId,
            ...(options?.scope !== undefined ? { scope: options.scope } : {}),
            ...(options?.ttlSecs !== undefined ? { ttl_secs: options.ttlSecs } : {}),
        });
    }
    setAutoSummary(enabled) {
        this.send({ type: "set_auto_summary", enabled });
    }
    /** List available models from all configured providers. */
    listModels() {
        return this.awaitEvent("model-list", { type: "list_models" }, (data) => data.models);
    }
    /** List skill and subagent definitions for the inline @ picker. */
    listMentionCandidates() {
        return this.awaitEvent("mention-candidates", { type: "list_mention_candidates" }, (data) => data);
    }
    /** List dynamically registered plugin slash commands. */
    listPluginCommands() {
        return this.awaitEvent("plugin-commands", { type: "list_plugin_commands" }, (data) => data.commands);
    }
    awaitMatchingEvent(event, message, timeoutMs, timeoutLabel, match) {
        const signal = this.connectionLifetime?.signal;
        return new Promise((resolve, reject) => {
            const cleanup = () => {
                clearTimeout(timer);
                signal?.removeEventListener("abort", onAbort);
                this.off(event, listener);
            };
            const listener = ((...args) => {
                const result = match(...args);
                if (result === null)
                    return;
                cleanup();
                if (result.ok)
                    resolve(result.value);
                else
                    reject(new Error(result.error));
            });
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
            }
            catch (error) {
                cleanup();
                reject(error);
            }
        });
    }
    /** Execute a plugin-registered slash command in the given session context. */
    executePluginCommand(sessionId, name, args, requestId = `pcmd_${Date.now()}_${Math.random().toString(36).slice(2)}`) {
        return this.awaitMatchingEvent("plugin-command-result", { type: "execute_plugin_command", session_id: sessionId, name, args, request_id: requestId }, 10_000, `plugin command ${name}`, (data) => {
            if (data.session_id !== sessionId || data.request_id !== requestId)
                return null;
            return data.error ? { ok: false, error: data.error } : { ok: true, value: data.output ?? "" };
        });
    }
    /** List sandboxed HTML UI panels declared by enabled extensions. */
    listPluginPanels() {
        return this.awaitEvent("plugin-panels", { type: "list_plugin_panels" }, (data) => data.panels);
    }
    /** Read the HTML entry file for an extension UI panel. */
    readPluginPanel(extension, panelId, requestId = `ppanel_${Date.now()}_${Math.random().toString(36).slice(2)}`) {
        return this.awaitMatchingEvent("plugin-panel-content", { type: "read_plugin_panel", extension, panel_id: panelId, request_id: requestId }, 10_000, `plugin panel ${extension}/${panelId}`, (data) => {
            if (data.extension !== extension || data.panel_id !== panelId || data.request_id !== requestId)
                return null;
            return data.error ? { ok: false, error: data.error } : { ok: true, value: data.html ?? "" };
        });
    }
    /** Forward an action payload from a panel iframe to its owning extension. */
    sendPluginPanelAction(extension, panelId, sessionId, payload, requestId = `paction_${Date.now()}_${Math.random().toString(36).slice(2)}`) {
        return this.awaitMatchingEvent("plugin-panel-action-result", { type: "plugin_panel_action", extension, panel_id: panelId, session_id: sessionId, request_id: requestId, payload }, 10_000, `panel action ${extension}/${panelId}`, (data) => {
            if (data.extension !== extension || data.panel_id !== panelId || data.request_id !== requestId)
                return null;
            return data.error ? { ok: false, error: data.error } : { ok: true, value: data.result };
        });
    }
    /** Subscribe or unsubscribe to live per-token events from a persistent child session.
     * Ref-counted per `(sessionId, childSessionId)` so overlapping views (e.g. a panel
     * and a child tab) do not cancel each other's stream prematurely. */
    subscribeChildSession(sessionId, childSessionId, subscribe) {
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
        if (current <= 0)
            return;
        if (current === 1) {
            this.childStreamSubscriptions.delete(key);
            this.send({
                type: "subscribe_child_session",
                session_id: sessionId,
                child_session_id: childSessionId,
                subscribe: false,
            });
        }
        else {
            this.childStreamSubscriptions.set(key, current - 1);
        }
    }
    /** Send a direct follow-up prompt to a persistent child session owned by `sessionId`. */
    promptChildSession(sessionId, childSessionId, text, requestId = `pchild_${Date.now()}_${Math.random().toString(36).slice(2)}`) {
        return this.awaitMatchingEvent("subagent-message-receipt", { type: "prompt_child_session", session_id: sessionId, child_session_id: childSessionId, request_id: requestId, text }, 10_000, `child session prompt ${childSessionId}`, (receipt) => {
            if (receipt.session_id !== sessionId
                || receipt.child_session_id !== childSessionId
                || receipt.request_id !== requestId) {
                return null;
            }
            if (receipt.status === "accepted")
                return { ok: true, value: undefined };
            return { ok: false, error: receipt.message ?? `prompt ${receipt.status}` };
        });
    }
    /** Switch the active session to a different model. Resolves when the
     *  daemon confirms via `model-switched`. */
    switchModel(provider, model) {
        return this.awaitEvent("model-switched", { type: "switch_model", provider, model }, (data) => data);
    }
    /** List available personas for the active session. Resolves when the
     *  daemon replies with `persona-list`. */
    listPersonas() {
        return this.awaitEvent("persona-list", { type: "list_personas" }, (data) => data.personas);
    }
    /** Switch the active session to a different persona. Fire-and-forget:
     *  the store is updated when the daemon confirms via `persona-switched`
     *  (handled by the bridge), so the caller doesn't need to await. */
    switchPersona(name) {
        this.send({ type: "switch_persona", name });
    }
    /** Set or clear the thinking/reasoning variant. Pass empty string or
     *  "none" to disable. Numeric token budgets ride this call as the string
     *  convention `"budget:<n>"` (e.g. `"budget:8192"`); use
     *  `setThinkingBudget` for that. Resolves when the daemon confirms via
     *  `thinking-variant-changed`. Returns the resolved variant name, or
     *  null if thinking was disabled. */
    setThinkingVariant(variant) {
        return this.awaitEvent("thinking-variant-changed", { type: "set_thinking_variant", variant }, (data) => data.variant ?? null);
    }
    /** Set a numeric token budget for thinking via `setThinkingVariant`
     *  (`"budget:<n>"`). Only valid for models that declare a
     *  `thinking_budget` range. */
    setThinkingBudget(tokens) {
        return this.setThinkingVariant(`budget:${tokens}`);
    }
    /** Set the permission mode for the active session. Mode is one of:
     *  "standard", "permissive", "auto", "auto_plus", "dangerous".
     *  Resolves when the daemon confirms via `permission-mode-changed`. */
    setPermissionMode(mode) {
        return this.awaitEvent("permission-mode-changed", { type: "set_permission_mode", mode }, (data) => data.mode);
    }
    // -- Phase 2: groups & archive --
    createGroup(name, color) {
        this.send({ type: "create_group", name, color });
    }
    updateGroup(groupId, opts) {
        this.send({ type: "update_group", group_id: groupId, ...opts });
    }
    deleteGroup(groupId) {
        this.send({ type: "delete_group", group_id: groupId });
    }
    assignSessionGroup(sessionId, groupId, position) {
        this.send({
            type: "assign_session_group",
            session_id: sessionId,
            group_id: groupId,
            position,
        });
    }
    archiveSession(sessionId, archived) {
        this.send({ type: "archive_session", session_id: sessionId, archived });
    }
    pinSession(sessionId, pinned) {
        this.send({ type: "pin_session", session_id: sessionId, pinned });
    }
    /** Regenerate the session title from the first user message via LLM.
     *  The daemon broadcasts `session-title-changed` when done. */
    regenerateTitle(sessionId) {
        this.send({ type: "regenerate_title", session_id: sessionId });
    }
    // -- Phase 3: file service --
    listDir(sessionId, path) {
        this.send({ type: "list_dir", session_id: sessionId, path, scoped_errors: true });
    }
    listFilesystemDir(path) {
        this.send({ type: "list_filesystem_dir", ...(path ? { path } : {}) });
    }
    readFilePreview(sessionId, path, maxBytes) {
        this.send({ type: "read_file_preview", session_id: sessionId, path, max_bytes: maxBytes, scoped_errors: true });
    }
    gitStatus(sessionId) {
        this.send({ type: "git_status", session_id: sessionId, scoped_errors: true });
    }
    readSessionDiff(sessionId, requestId, path) {
        this.send({ type: "read_session_file_diff", session_id: sessionId, request_id: requestId, path });
    }
    watchWorkspace(sessionId, enabled) {
        this.send({ type: "watch_workspace", session_id: sessionId, enabled });
    }
    openPath(sessionId, path) {
        this.send({ type: "open_path", session_id: sessionId, path });
    }
    unflagFile(sessionId, path) {
        this.send({ type: "unflag_file", session_id: sessionId, path });
    }
    /** Ping the daemon; resolves with the daemon version once a pong arrives. */
    ping() {
        return new Promise((resolve, reject) => {
            const signal = this.connectionLifetime?.signal;
            const cleanup = () => {
                clearTimeout(timeout);
                this.off("pong", onPong);
                signal?.removeEventListener("abort", onDisconnect);
            };
            const onPong = (data) => {
                cleanup();
                resolve(data.version);
            };
            const fail = (error) => { cleanup(); reject(error); };
            const onDisconnect = () => fail(signal?.reason);
            const timeout = setTimeout(() => fail(new Error("The daemon did not respond to its protocol check.")), 3000);
            signal?.addEventListener("abort", onDisconnect, { once: true });
            this.on("pong", onPong);
            try {
                this.send({ type: "ping" });
            }
            catch (error) {
                fail(error);
            }
        });
    }
    /** Upload an attachment blob to the daemon's content-addressed store. */
    uploadAttachment(dataBase64, mime, filename) {
        const requestId = `att-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
        return new Promise((resolve, reject) => {
            const signal = this.connectionLifetime?.signal;
            const cleanup = () => {
                clearTimeout(timeout);
                this.off("attachment-uploaded", onUploaded);
                signal?.removeEventListener("abort", onDisconnect);
            };
            const onUploaded = (data) => {
                if (data.request_id !== requestId)
                    return;
                cleanup();
                resolve({ id: data.id, url: data.url, mime: data.mime, size: data.size });
            };
            const fail = (error) => { cleanup(); reject(error); };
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
            }
            catch (error) {
                fail(error);
            }
        });
    }
    /** Fetch an attachment blob by content ID from the daemon's blob store. */
    getAttachment(id) {
        const requestId = `att-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
        return new Promise((resolve, reject) => {
            const signal = this.connectionLifetime?.signal;
            const cleanup = () => {
                clearTimeout(timeout);
                this.off("attachment-data", onData);
                signal?.removeEventListener("abort", onDisconnect);
            };
            const onData = (data) => {
                if (data.request_id !== requestId)
                    return;
                cleanup();
                resolve({ id: data.id, data_base64: data.data_base64, size: data.size });
            };
            const fail = (error) => { cleanup(); reject(error); };
            const onDisconnect = () => fail(signal?.reason);
            const timeout = setTimeout(() => fail(new Error("Attachment fetch timed out.")), 15000);
            signal?.addEventListener("abort", onDisconnect, { once: true });
            this.on("attachment-data", onData);
            try {
                this.send({ type: "get_attachment", request_id: requestId, id });
            }
            catch (error) {
                fail(error);
            }
        });
    }
    /** Enqueue a follow-up or steer interruption message on a session. */
    enqueueMessage(sessionId, text, mode = "follow_up", attachments = []) {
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
    updateQueuedMessage(sessionId, id, patch) {
        this.send({
            type: "update_queued_message",
            session_id: sessionId,
            id,
            ...(patch.text !== undefined ? { text: patch.text } : {}),
            ...(patch.mode !== undefined ? { mode: patch.mode } : {}),
        });
    }
    /** Remove a pending queued message before it runs. */
    removeQueuedMessage(sessionId, id) {
        this.send({ type: "remove_queued_message", session_id: sessionId, id });
    }
    /** List known projects (recent session cwds). */
    listProjects() {
        this.send({ type: "list_projects" });
    }
    async registerBrowserPage(sessionId, pageInstance, cdpEndpoint, targetId, focusUrl) {
        if (focusUrl !== undefined) {
            const socket = this.ws;
            if (!socket || !this.hasConfirmedSession(sessionId))
                throw new Error("Browser input requires a confirmed session on this connection.");
            if (!this.browserFocusPreflight) {
                const check = new Promise((resolve, reject) => {
                    const cleanup = () => {
                        clearTimeout(timeout);
                        this.off("pong", onPong);
                        this.off("close", onConnectionChanged);
                        this.off("error", onConnectionChanged);
                    };
                    const onPong = (data) => { cleanup(); resolve(data.browser_focus_preflight); };
                    const onConnectionChanged = () => {
                        if (this.ws === socket)
                            return;
                        cleanup();
                        reject(new Error("The daemon disconnected before confirming browser focus support."));
                    };
                    const timeout = setTimeout(() => { cleanup(); reject(new Error("The daemon did not confirm browser focus support.")); }, 3000);
                    this.on("pong", onPong);
                    this.on("close", onConnectionChanged);
                    this.on("error", onConnectionChanged);
                    try {
                        this.send({ type: "ping" });
                    }
                    catch (error) {
                        cleanup();
                        reject(error);
                    }
                });
                this.browserFocusPreflight = check;
                void check.catch(() => { if (this.browserFocusPreflight === check)
                    this.browserFocusPreflight = null; });
            }
            const supported = await this.browserFocusPreflight;
            if (this.ws !== socket || !this.hasConfirmedSession(sessionId))
                throw new Error("The daemon connection changed before browser page registration.");
            if (!supported)
                throw new Error("Update the daemon to enable safe browser input.");
        }
        return this.browserPageRequest({ type: "register_browser_page", session_id: sessionId, page_instance: pageInstance, cdp_endpoint: cdpEndpoint, target_id: targetId, focus_url: focusUrl });
    }
    unregisterBrowserPage(sessionId, pageInstance) {
        return this.browserPageRequest({ type: "unregister_browser_page", session_id: sessionId, page_instance: pageInstance });
    }
    browserPageRequest(message) {
        return new Promise((resolve, reject) => {
            const cleanup = () => {
                clearTimeout(timeout);
                this.off("browser-page-registration", onReply);
                this.off("close", onClose);
            };
            const onReply = (reply) => {
                if (reply.session_id !== message.session_id || reply.page_instance !== message.page_instance)
                    return;
                cleanup();
                if (reply.error)
                    reject(new Error(reply.error));
                else
                    resolve();
            };
            const onClose = () => { cleanup(); reject(new Error("The daemon disconnected while updating the browser page.")); };
            const timeout = setTimeout(() => { cleanup(); reject(new Error("The daemon did not acknowledge the browser page.")); }, 10000);
            this.on("browser-page-registration", onReply);
            this.on("close", onClose);
            try {
                this.send(message);
            }
            catch (error) {
                cleanup();
                reject(error);
            }
        });
    }
    browserOpen(url, tabId) { this.send({ type: "browser_open", url, tab_id: tabId }); }
    browserSnapshot(tabId) { this.send({ type: "browser_snapshot", tab_id: tabId }); }
    browserScreenshot(annotate = false, tabId) { this.send({ type: "browser_screenshot", annotate, tab_id: tabId }); }
    browserClick(selector, tabId) { this.send({ type: "browser_click", selector, tab_id: tabId }); }
    browserFill(selector, text, tabId) { this.send({ type: "browser_fill", selector, text, tab_id: tabId }); }
    browserPress(key, tabId) { this.send({ type: "browser_press", key, tab_id: tabId }); }
    browserClose(tabId) { this.send({ type: "browser_close", tab_id: tabId }); }
    terminalOpen(rows, cols, options) {
        this.send({
            type: "terminal_open",
            rows,
            cols,
            ...(options?.pixelWidth !== undefined ? { pixel_width: options.pixelWidth } : {}),
            ...(options?.pixelHeight !== undefined ? { pixel_height: options.pixelHeight } : {}),
            ...(options?.cwd !== undefined ? { cwd: options.cwd } : {}),
        });
    }
    terminalList() {
        this.send({ type: "terminal_list" });
    }
    terminalAttach(terminalId, options) {
        this.send({
            type: "terminal_attach",
            terminal_id: terminalId,
            ...(options?.rows !== undefined ? { rows: options.rows } : {}),
            ...(options?.cols !== undefined ? { cols: options.cols } : {}),
            ...(options?.pixelWidth !== undefined ? { pixel_width: options.pixelWidth } : {}),
            ...(options?.pixelHeight !== undefined ? { pixel_height: options.pixelHeight } : {}),
        });
    }
    terminalDetach(terminalId) {
        this.send({ type: "terminal_detach", terminal_id: terminalId });
    }
    terminalInput(terminalId, bytes) {
        const arr = Array.isArray(bytes) ? Uint8Array.from(bytes) : bytes;
        this.send({
            type: "terminal_input",
            terminal_id: terminalId,
            data_base64: encodeTerminalBytesBase64(arr),
        });
    }
    terminalResize(terminalId, rows, cols, options) {
        this.send({
            type: "terminal_resize",
            terminal_id: terminalId,
            rows,
            cols,
            ...(options?.pixelWidth !== undefined ? { pixel_width: options.pixelWidth } : {}),
            ...(options?.pixelHeight !== undefined ? { pixel_height: options.pixelHeight } : {}),
        });
    }
    terminalClose(terminalId) {
        this.send({ type: "terminal_close", terminal_id: terminalId });
    }
    // -------------------------------------------------------------------------
    // Event registration
    // -------------------------------------------------------------------------
    on(event, cb) {
        let set = this.listeners.get(event);
        if (!set) {
            set = new Set();
            this.listeners.set(event, set);
        }
        set.add(cb);
    }
    off(event, cb) {
        this.listeners.get(event)?.delete(cb);
    }
    emit(event, ...args) {
        const set = this.listeners.get(event);
        if (!set)
            return;
        for (const cb of set) {
            try {
                cb(...args);
            }
            catch (e) {
                // Never let one listener's throw break the dispatch loop.
                console.error("[mew] listener for", event, "threw:", e);
            }
        }
    }
    // -------------------------------------------------------------------------
    // Wire dispatch
    // -------------------------------------------------------------------------
    dispatch(msg) {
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
                this.emit("permission-request", {
                    request_id: msg.request_id,
                    tool_name: msg.tool_name,
                    input: msg.input,
                }, (decision) => this.respondToPermission(msg.request_id, decision));
                break;
            case "workspace_permission_request":
                this.emit("workspace-permission-request", {
                    request_id: msg.request_id,
                    path: msg.path,
                }, (decision) => this.respondToPermission(msg.request_id, decision));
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
                this.emit("permission-request", {
                    request_id: msg.request_id,
                    parent_call_id: msg.parent_call_id,
                    tool_name: msg.tool_name,
                    input: msg.input,
                }, (decision) => this.respondToPermission(msg.request_id, decision));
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
                if (!this.isSessionAttached(msg.session_id))
                    break;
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
                    if (!socket || pending.socket === socket)
                        continue;
                    if (this.protocolVersion < 3) {
                        pending.finish("unknown");
                        continue;
                    }
                    pending.socket = socket;
                    try {
                        this.send({ type: "read_prompt_receipt", session_id: sessionId, request_id: pending.requestId });
                    }
                    catch {
                        pending.finish("unknown");
                    }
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
                const _exhaustive = msg;
                throw new Error(`unhandled ServerMessage: ${_exhaustive.type}`);
            }
        }
    }
    send(msg) {
        if (this.pendingSessionCommands > 0 && [
            "prompt", "cancel", "guide", "slash_command", "switch_model", "switch_persona",
            "set_thinking_variant", "set_permission_mode", "set_auto_title", "set_auto_summary", "migrate_automation_settings",
        ].includes(msg.type)) {
            throw new Error("Wait until switching conversations finishes.");
        }
        if (!this.ws)
            throw new Error("not connected");
        if (this.debug)
            console.debug("[mew] ->", msg);
        this.ws.send(JSON.stringify(msg));
    }
    /** Return the last confirmed session ID, which can outlive its connection. */
    getSessionId() {
        return this.sessionId;
    }
}
//# sourceMappingURL=index.js.map