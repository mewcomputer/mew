//! Extension broker — implements `Dispatcher` by routing hook calls to
//! extension processes with capability enforcement, concurrency, timeouts,
//! and audit logging.
//!
//! The broker sits between `mew-agent` (which calls `Dispatcher` methods)
//! and `mew-hooks-runtime`'s transport layer (`PluginSlot` /
//! `call_via_handles`). It owns `Vec<Arc<PluginSlot>>` and implements
//! `Dispatcher` by routing each hook call through one of four strategies:
//!
//! - **observe-event**: fire-and-forget notification to all eligible extensions
//! - **mutate-pipe**: concurrent `join_all`, last-writer-wins by alphabetical name
//! - **gate-audit**: like mutate-pipe but also writes a `GateAuditEntry`
//! - **registration**: collision-rejecting tool/command registration

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tracing::{debug, error, info, warn};

use mew_hooks::{
    AsyncHostRpcFn, BoxFuture, ChatParams, Dispatcher, HookId, HookOutcome, HostRpcError,
    PermissionDecision, PluginHost, PluginPanelDef, SlashCommandDef, ToolCall, ToolCallMeta,
    ToolOutput, ToolRegistration,
};
use mew_message::Message;

use mew_hooks_runtime::{call_via_handles, PluginHandles, PluginLoader, PluginSlot, SpawnSpec};

use sha2::Digest;

use crate::audit::{GateAuditEntry, GateOutcome};
use crate::audit_log::AuditLog;
use crate::capabilities::{Capability, CapabilitySet, EventContent, EventScope};
use crate::discovery::DiscoveredExtension;
use crate::manifest::{EventsConfig, PanelManifest};
use crate::principal::Principal;

/// Maximum panel HTML size loaded over the wire protocol (2 MiB).
const MAX_PANEL_HTML_BYTES: u64 = 2 * 1024 * 1024;

// ── ExtensionBroker ─────────────────────────────────────────────────

/// The extension broker — a `Dispatcher` impl that routes hook calls
/// to extension subprocesses with capability enforcement and audit logging.
///
/// Replaces `SubprocessDispatcher` as the runtime's `Dispatcher`. The
/// `SubprocessDispatcher` type stays as dead code for rollback safety;
/// a follow-up PR removes it.
pub struct ExtensionBroker {
    /// Extension slots, sorted alphabetically by name.
    slots: Vec<Arc<PluginSlot>>,
    /// Per-plugin hook configuration from config.toml.
    configs: HashMap<String, mew_hooks::PluginHookConfig>,
    /// One principal per slot (capability set for enforcement).
    principals: Vec<Principal>,
    /// Optional manifest event subscription filter per slot (same index as `slots`).
    events_configs: Vec<Option<EventsConfig>>,
    /// Gate and privileged RPC audit log writer.
    audit: Arc<AuditLog>,
    /// Session ID for audit entries (set by the agent setup path).
    session_id: Option<String>,
    /// Registered tool names → extension name (for collision detection).
    registered_tools: std::sync::Mutex<HashMap<String, String>>,
    /// Registered command names → extension name (for collision detection).
    registered_commands: std::sync::Mutex<HashMap<String, String>>,
    /// Declared UI panels from enabled extensions that hold `Capability::Ui`:
    /// `(extension_name, extension_root, panels)`.
    panels: Vec<(String, PathBuf, Vec<PanelManifest>)>,
}

impl ExtensionBroker {
    /// Default timeout: reads `MEW_PLUGIN_TIMEOUT_MS` env var, falls back to 5s.
    pub fn default_timeout() -> Duration {
        std::env::var("MEW_PLUGIN_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or_else(|| Duration::from_secs(5))
    }

    /// Construct from plugin discovery dirs, host, disabled list, configs, timeout.
    ///
    /// The consent resolver is called for each discovered plugin/extension to
    /// determine capabilities. Pass `None` to approve all (tests / backward compat).
    ///
    /// `discovered_extensions` provides manifest-based extension packages that
    /// should be spawned with `SpawnSpec::Command`. Bare executables in `dirs`
    /// are handled by `PluginLoader` (legacy path). Declarative-only extensions
    /// (no `entry.run`) are skipped here — their `[provides]` paths are handled
    /// by `build_session_agent`.
    pub async fn from_dirs_filtered_with_config(
        dirs: Vec<PathBuf>,
        host: PluginHost,
        disabled: &[String],
        configs: HashMap<String, mew_hooks::PluginHookConfig>,
        global_timeout: Duration,
        consent_resolver: Option<crate::consent::ConsentResolver>,
        discovered_extensions: &[DiscoveredExtension],
    ) -> anyhow::Result<Self> {
        // Validate plugin configs.
        for (name, cfg) in &configs {
            cfg.validate(name);
        }

        let loader = PluginLoader::new(dirs);
        let plugin_paths: Vec<PathBuf> = loader
            .discover_executables()
            .into_iter()
            .filter(|path| {
                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                !disabled.contains(&name)
            })
            .collect();

        let audit = Arc::new(AuditLog::with_audit_dir(
            mew_config::data_dir().join("extensions").join("audit"),
        ));
        let principals_by_name: Arc<std::sync::RwLock<HashMap<String, Principal>>> =
            Arc::new(std::sync::RwLock::new(HashMap::new()));
        let mut host = host;
        if let Some(backend_rpc) = host.rpc.take() {
            host.rpc = Some(wrap_rpc_with_capabilities(
                backend_rpc,
                Arc::clone(&principals_by_name),
                Arc::clone(&audit),
            ));
        }

        let host = Arc::new(host);
        let mut entries: Vec<(Arc<PluginSlot>, Principal, Option<EventsConfig>)> = Vec::new();
        let mut registered_panels: Vec<(String, PathBuf, Vec<PanelManifest>)> = Vec::new();

        // ── Bare-executable plugins (legacy path) ──
        for path in &plugin_paths {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string();

            let plugin_timeout = configs
                .get(&name)
                .and_then(|c| c.timeout_ms)
                .map(Duration::from_millis)
                .unwrap_or(global_timeout);

            // Check consent before spawning: `Denied` skips spawn completely,
            // while `Restricted` spawns with observe-only capabilities.
            let decision = match &consent_resolver {
                Some(resolver) => resolver(&name, None),
                None => crate::consent::ConsentDecision::Approved,
            };
            if matches!(decision, crate::consent::ConsentDecision::Denied) {
                warn!("plugin '{}' denied by consent; skipping spawn", name);
                continue;
            }
            let caps = decision.to_caps(CapabilitySet::legacy_full());
            let principal = Principal::extension(name.clone(), caps);
            principals_by_name
                .write()
                .unwrap()
                .insert(name.clone(), principal.clone());

            match PluginSlot::spawn_named(
                name.clone(),
                SpawnSpec::Path(path.clone()),
                host.as_ref().clone(),
                plugin_timeout,
            )
            .await
            {
                Ok(slot) => {
                    entries.push((slot, principal, None));
                }
                Err(e) => {
                    principals_by_name.write().unwrap().remove(&name);
                    warn!("failed to start plugin {}: {}", path.display(), e);
                }
            }
        }

        // ── Manifest-based extensions (SpawnSpec::Command path) ──
        for ext in discovered_extensions {
            // Skip disabled extensions.
            if disabled.contains(&ext.name) {
                debug!("extension '{}' is disabled, skipping spawn", ext.name);
                continue;
            }

            // Skip declarative-only extensions (no entry.run).
            // Their [provides] paths are handled by build_session_agent.
            let run = match ext.run_command() {
                Some(cmd) if !cmd.is_empty() => cmd,
                _ => {
                    debug!(
                        "extension '{}' has no entry.run, skipping spawn (declarative-only)",
                        ext.name
                    );
                    continue;
                }
            };

            let program = &run[0];
            let args: Vec<String> = run[1..].to_vec();

            // Build sandbox profile for manifest-based extensions.
            let storage_dir = mew_config::config_dir()
                .join("extensions")
                .join("storage")
                .join(&ext.name);
            if let Err(e) = tokio::fs::create_dir_all(&storage_dir).await {
                warn!(
                    "failed to create storage dir for extension '{}': {}",
                    ext.name, e
                );
            }
            let canonical_storage_dir = tokio::fs::canonicalize(&storage_dir)
                .await
                .unwrap_or_else(|_| storage_dir.clone());
            let sandbox = if crate::sandbox::sandbox_available() {
                let package_dir = &ext.root;
                let cfg = crate::sandbox::build_sandbox_profile(
                    package_dir,
                    &canonical_storage_dir,
                    &ext.manifest.sandbox,
                );
                Some((cfg.profile_text, cfg.params))
            } else {
                tracing::warn!("extension '{}' running unsandboxed (platform)", ext.name);
                None
            };

            let plugin_timeout = configs
                .get(&ext.name)
                .and_then(|c| c.timeout_ms)
                .map(Duration::from_millis)
                .unwrap_or(global_timeout);

            // Check consent before spawning: `Denied` skips spawn completely,
            // while `Restricted` spawns with observe-only capabilities.
            let decision = match &consent_resolver {
                Some(resolver) => resolver(&ext.name, Some(&ext.manifest)),
                None => crate::consent::ConsentDecision::ApprovedWithCaps(
                    ext.manifest.requested_capabilities(),
                ),
            };
            if matches!(decision, crate::consent::ConsentDecision::Denied) {
                warn!("extension '{}' denied by consent; skipping spawn", ext.name);
                continue;
            }
            let caps = decision.to_caps(CapabilitySet::observe_only());
            let principal = Principal::extension(ext.name.clone(), caps);
            let has_ui = principal.has_capability(&Capability::Ui);
            principals_by_name
                .write()
                .unwrap()
                .insert(ext.name.clone(), principal.clone());
            let events_cfg = ext.manifest.extension.capabilities.events.clone();

            match PluginSlot::spawn_named(
                ext.name.clone(),
                SpawnSpec::Command {
                    program: program.clone(),
                    args,
                    cwd: Some(ext.root.clone()),
                    env: vec![(
                        "MEW_STORAGE_DIR".to_string(),
                        canonical_storage_dir.to_string_lossy().into_owned(),
                    )],
                    sandbox,
                },
                host.as_ref().clone(),
                plugin_timeout,
            )
            .await
            {
                Ok(slot) => {
                    info!("spawned manifest extension '{}'", ext.name);
                    if !ext.manifest.provides.panels.is_empty() && has_ui {
                        registered_panels.push((
                            ext.name.clone(),
                            ext.root.clone(),
                            ext.manifest.provides.panels.clone(),
                        ));
                    }
                    entries.push((slot, principal, events_cfg));
                }
                Err(e) => {
                    principals_by_name.write().unwrap().remove(&ext.name);
                    warn!("failed to start extension '{}': {}", ext.name, e);
                }
            }
        }

        // Sort alphabetically by slot name for deterministic hook ordering.
        entries.sort_by(|a, b| a.0.name().cmp(b.0.name()));
        registered_panels.sort_by(|a, b| a.0.cmp(&b.0));
        let mut slots = Vec::with_capacity(entries.len());
        let mut principals = Vec::with_capacity(entries.len());
        let mut events_configs = Vec::with_capacity(entries.len());
        for (slot, principal, events_cfg) in entries {
            slots.push(slot);
            principals.push(principal);
            events_configs.push(events_cfg);
        }

        Ok(Self {
            slots,
            configs,
            principals,
            events_configs,
            audit,
            session_id: None,
            registered_tools: std::sync::Mutex::new(HashMap::new()),
            registered_commands: std::sync::Mutex::new(HashMap::new()),
            panels: registered_panels,
        })
    }

    /// Map a host RPC method name to `(required_capability, should_audit)`.
    pub fn rpc_capability(method: &str) -> Option<(Capability, bool)> {
        match method {
            "sessions/list" | "sessions/get" => Some((Capability::SessionsRead, false)),
            "sessions/create" | "sessions/set-model" | "sessions/delete" | "groups/create" => {
                Some((Capability::SessionsManage, true))
            }
            "sessions/prompt" | "sessions/cancel" => Some((Capability::SessionsPrompt, true)),
            "ui/panel-event" | "ui/open-panel" | "ui/panel-status" => Some((Capability::Ui, false)),
            "models/list" => Some((Capability::ConfigRead, false)),
            _ => None,
        }
    }

    /// Broadcast a daemon lifecycle event to all healthy extensions whose
    /// granted `events:*` capability and manifest `events.types` filter match.
    pub async fn emit_event(
        &self,
        event_type: &str,
        session_id: Option<&str>,
        content_level: EventContent,
        payload: Value,
    ) {
        let required = Capability::Events {
            scope: EventScope::Global,
            content: content_level,
        };
        let params = serde_json::json!({
            "type": event_type,
            "session_id": session_id,
            "payload": payload,
        });
        for (idx, slot) in self.slots.iter().enumerate() {
            if !slot.is_healthy() {
                continue;
            }
            if !self.principals[idx].has_capability(&required) {
                continue;
            }
            if let Some(cfg) = &self.events_configs[idx] {
                if !cfg.types.is_empty() && !cfg.types.iter().any(|t| t == event_type) {
                    continue;
                }
            }
            slot.notify("on-event", &params).await;
        }
    }

    /// Set the session ID for audit log entries.
    pub fn set_session_id(&mut self, id: String) {
        self.session_id = Some(id);
    }

    /// Read audit entries for a given extension (for tests and `mew ext audit`).
    pub fn audit_entries(&self, extension_name: &str) -> Vec<crate::audit::GateAuditEntry> {
        self.audit.read_all(extension_name)
    }

    /// True if `plugin_name` should receive `hook` for the given `subject`.
    fn should_fire(&self, plugin_name: &str, hook: &str, subject: Option<&str>) -> bool {
        match self.configs.get(plugin_name) {
            None => true,
            Some(cfg) => {
                if cfg.is_hook_disabled(hook) {
                    return false;
                }
                match subject {
                    Some(s) => cfg.matches(hook, s),
                    None => true,
                }
            }
        }
    }

    /// Map a `HookId` to its required capability.
    /// Returns `None` for lifecycle hooks (init/shutdown).
    pub fn hook_capability(hook: HookId) -> Option<Capability> {
        match hook {
            // observe-event
            HookId::ProviderEvent
            | HookId::ToolError
            | HookId::SubagentStart
            | HookId::SubagentEnd
            | HookId::TurnEnd
            | HookId::PreModelTurn
            | HookId::Stop
            | HookId::PreCompaction
            | HookId::PostCompaction
            | HookId::PersonaChange
            | HookId::SessionSave
            | HookId::ModelFinish => Some(Capability::HooksObserve),

            // mutate-pipe
            HookId::SystemPrompt
            | HookId::UserInput
            | HookId::ChatMessage
            | HookId::ToolExecuteAfter => Some(Capability::HooksMutate),

            HookId::ChatParams => Some(Capability::HooksMutateChatParams),
            HookId::ChatHeaders => Some(Capability::HooksMutateHeaders),
            HookId::ShellEnv => Some(Capability::HooksMutateShellEnv),

            // gate-audit
            HookId::ToolExecuteBefore | HookId::PermissionAsk => Some(Capability::HooksGate),
            // registration — handled separately, not via capability check
            // lifecycle — no capability required
        }
    }

    /// Check if slot at `idx` has the capability for `hook` and should fire.
    fn check_capability(&self, idx: usize, hook: HookId, subject: Option<&str>) -> bool {
        let slot = &self.slots[idx];
        if !slot.is_healthy() {
            return false;
        }
        if !self.should_fire(slot.name(), hook.as_config(), subject) {
            return false;
        }
        match Self::hook_capability(hook) {
            None => true, // lifecycle hooks
            Some(required) => {
                let has = self.principals[idx].has_capability(&required);
                if !has {
                    debug!(
                        "extension {} lacks capability {} for hook {}",
                        slot.name(),
                        required.id(),
                        hook.as_config()
                    );
                }
                has
            }
        }
    }

    /// True if any healthy extension is enabled and capable for `hook`.
    fn has_eligible_slot(&self, hook: HookId, subject: Option<&str>) -> bool {
        (0..self.slots.len()).any(|idx| self.check_capability(idx, hook, subject))
    }

    /// Fire-and-forget notification to all eligible extensions.
    /// Extensions are notified concurrently (join_all) so a single
    /// slow/dead extension can't stall the turn loop.
    async fn notify_all_filtered(&self, hook: HookId, params: Value, subject: Option<&str>) {
        let wire = hook.as_wire().to_string();
        let futs: Vec<_> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(idx, _)| self.check_capability(*idx, hook, subject))
            .map(|(_, slot)| {
                let wire = wire.clone();
                let params = params.clone();
                async move { slot.notify(&wire, &params).await }
            })
            .collect();
        futures::future::join_all(futs).await;
    }

    /// Pipe a value through extensions, filtering by hook + subject.
    /// All eligible extensions run in parallel; last alphabetical
    /// non-error response wins.
    async fn pipe_json_filtered<T, G>(
        &self,
        hook: HookId,
        initial: &str,
        subject: Option<&str>,
        parse: G,
    ) -> T
    where
        G: Fn(&str) -> T,
    {
        let wire = hook.as_wire().to_string();
        let params = serde_json::json!({ "value": initial });

        let mut candidates: Vec<(String, PluginHandles)> = Vec::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            if !self.check_capability(idx, hook, subject) {
                continue;
            }
            let receiver = slot.handles();
            let handles = receiver.borrow().clone();
            candidates.push((slot.name().to_string(), handles));
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0));

        let results = futures::future::join_all(candidates.iter().map(|(name, handles)| {
            let params = params.clone();
            let method = wire.clone();
            let name = name.clone();
            let handles = handles.clone();
            async move {
                let result = call_via_handles(&name, &method, &params, &handles).await;
                (name, result)
            }
        }))
        .await;

        let mut last: Option<String> = None;
        for (name, result) in results {
            match result {
                Ok(s) => last = Some(s),
                Err(e) => error!("plugin {} {}() failed: {}", name, wire, e),
            }
        }
        match last {
            Some(v) => parse(&v),
            None => parse(initial),
        }
    }

    /// Like `pipe_json_filtered` but returns the raw last response.
    /// Used by gate hooks so they can detect Block/Suppress markers.
    async fn pipe_json_raw(
        &self,
        hook: HookId,
        initial: &str,
        subject: Option<&str>,
    ) -> Vec<(String, Option<String>)> {
        let wire = hook.as_wire().to_string();
        let params = serde_json::json!({ "value": initial });

        let mut candidates: Vec<(String, PluginHandles)> = Vec::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            if !self.check_capability(idx, hook, subject) {
                continue;
            }
            let receiver = slot.handles();
            let handles = receiver.borrow().clone();
            candidates.push((slot.name().to_string(), handles));
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0));

        let results = futures::future::join_all(candidates.iter().map(|(name, handles)| {
            let params = params.clone();
            let method = wire.clone();
            let name = name.clone();
            let handles = handles.clone();
            async move {
                let result = call_via_handles(&name, &method, &params, &handles).await;
                (name, result)
            }
        }))
        .await;

        results
            .into_iter()
            .map(|(name, result)| match result {
                Ok(s) => (name, Some(s)),
                Err(e) => {
                    error!("plugin {} {}() failed: {}", name, wire, e);
                    (name, None)
                }
            })
            .collect()
    }

    /// Check whether a raw plugin response indicates Block or Suppress.
    fn detect_outcome(raw: &str) -> Option<HookOutcome<()>> {
        let trimmed = raw.trim();
        let lower = trimmed.to_lowercase();
        if lower == "suppress" {
            Some(HookOutcome::Suppress)
        } else if let Some(reason) = lower.strip_prefix("block") {
            let reason = reason.trim_start_matches(':').trim();
            if reason.is_empty() {
                Some(HookOutcome::Block("blocked by plugin".into()))
            } else {
                Some(HookOutcome::Block(reason.into()))
            }
        } else {
            None
        }
    }
}

// ── Dispatcher impl ─────────────────────────────────────────────────

#[async_trait]
impl Dispatcher for ExtensionBroker {
    async fn init(&self, _host: &PluginHost) {
        for slot in &self.slots {
            if let Err(e) = slot.call("init", &serde_json::json!({})).await {
                error!("plugin {} init failed: {}", slot.name(), e);
            } else {
                info!("plugin {} initialised", slot.name());
            }
        }
    }

    async fn shutdown(&self) {
        for slot in &self.slots {
            slot.shutdown().await;
        }
    }

    async fn on_provider_event(&self, ev: &mew_provider::ProviderEvent) {
        let json = serde_json::to_string(ev).unwrap_or_default();
        let params = serde_json::json!({
            "event": Value::String(json),
        });
        self.notify_all_filtered(HookId::ProviderEvent, params, None)
            .await;
    }

    async fn on_tool_error(&self, call: &ToolCall, error: &str) {
        let params = serde_json::json!({
            "tool_name": &call.tool_name,
            "call_id": &call.call_id,
            "error": error,
        });
        self.notify_all_filtered(HookId::ToolError, params, Some(&call.tool_name))
            .await;
    }

    async fn on_subagent_start(
        &self,
        name: &str,
        parent_call_id: &str,
        display_name: Option<&str>,
    ) {
        let params = serde_json::json!({
            "name": name,
            "parent_call_id": parent_call_id,
            "display_name": display_name,
        });
        self.notify_all_filtered(HookId::SubagentStart, params, None)
            .await;
    }

    async fn on_subagent_end(&self, name: &str, parent_call_id: &str, outcome: &str) {
        let params = serde_json::json!({
            "name": name,
            "parent_call_id": parent_call_id,
            "outcome": outcome,
        });
        self.notify_all_filtered(HookId::SubagentEnd, params, None)
            .await;
    }

    async fn on_turn_end(&self, messages: &[Message]) {
        if !self.has_eligible_slot(HookId::TurnEnd, None) {
            return;
        }
        let json = serde_json::to_string(messages).unwrap_or_default();
        let params = serde_json::json!({
            "messages": Value::String(json),
        });
        self.notify_all_filtered(HookId::TurnEnd, params, None)
            .await;
    }

    async fn on_pre_model_turn(&self, messages: &[Message], system: &str) {
        if !self.has_eligible_slot(HookId::PreModelTurn, None) {
            return;
        }
        let json = serde_json::to_string(messages).unwrap_or_default();
        let params = serde_json::json!({
            "messages": Value::String(json),
            "system": system,
        });
        self.notify_all_filtered(HookId::PreModelTurn, params, None)
            .await;
    }

    async fn on_stop(&self) {
        self.notify_all_filtered(HookId::Stop, serde_json::json!({}), None)
            .await;
    }

    async fn on_pre_compaction(&self, messages: &[Message]) {
        if !self.has_eligible_slot(HookId::PreCompaction, None) {
            return;
        }
        let json = serde_json::to_string(messages).unwrap_or_default();
        let params = serde_json::json!({
            "messages": Value::String(json),
        });
        self.notify_all_filtered(HookId::PreCompaction, params, None)
            .await;
    }

    async fn on_post_compaction(&self, messages: &[Message]) {
        if !self.has_eligible_slot(HookId::PostCompaction, None) {
            return;
        }
        let json = serde_json::to_string(messages).unwrap_or_default();
        let params = serde_json::json!({
            "messages": Value::String(json),
        });
        self.notify_all_filtered(HookId::PostCompaction, params, None)
            .await;
    }

    async fn on_system_prompt(&self, prompt: String) -> String {
        self.pipe_json_filtered(HookId::SystemPrompt, &prompt, None, |s| s.to_string())
            .await
    }

    async fn on_chat_message(&self, msg: Message) -> Message {
        let json = serde_json::to_string(&msg).unwrap_or_default();
        self.pipe_json_filtered(HookId::ChatMessage, &json, None, |s| {
            serde_json::from_str(s).unwrap_or(msg.clone())
        })
        .await
    }

    async fn on_chat_params(&self, p: ChatParams) -> ChatParams {
        let json = serde_json::to_value(&p).unwrap_or_default().to_string();
        self.pipe_json_filtered(HookId::ChatParams, &json, None, |s| {
            serde_json::from_str(s).unwrap_or(p.clone())
        })
        .await
    }

    async fn on_chat_headers(&self, h: http::HeaderMap) -> http::HeaderMap {
        let pairs: Vec<(String, String)> = h
            .iter()
            .map(|(n, v)| (n.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let json = serde_json::to_string(&pairs).unwrap_or_default();
        let result: Vec<(String, String)> = self
            .pipe_json_filtered(HookId::ChatHeaders, &json, None, |s| {
                serde_json::from_str(s).unwrap_or(pairs.clone())
            })
            .await;
        let mut headers = http::HeaderMap::new();
        for (name, value) in &result {
            if let (Ok(n), Ok(v)) = (
                http::HeaderName::from_bytes(name.as_bytes()),
                http::HeaderValue::from_str(value),
            ) {
                headers.insert(n, v);
            }
        }
        headers
    }

    async fn on_tool_execute_before(&self, call: &ToolCall, input: Value) -> HookOutcome<Value> {
        let json = input.to_string();
        let results = self
            .pipe_json_raw(HookId::ToolExecuteBefore, &json, Some(&call.tool_name))
            .await;

        let mut last: Option<String> = None;
        for (ext_name, raw_opt) in &results {
            let raw = match raw_opt {
                Some(r) => r,
                None => continue,
            };

            // Audit the gate decision.
            let outcome = match Self::detect_outcome(raw) {
                Some(HookOutcome::Proceed(_)) => GateOutcome::Proceed,
                Some(HookOutcome::Block(_)) => GateOutcome::Block,
                Some(HookOutcome::Suppress) => GateOutcome::Suppress,
                None => {
                    // Check if the value was mutated (different from input).
                    if raw.trim() != json.trim() {
                        GateOutcome::Mutated
                    } else {
                        GateOutcome::Proceed
                    }
                }
            };
            self.audit.log(crate::audit::GateAuditEntry::new(
                ext_name.clone(),
                self.session_id.clone().unwrap_or_else(|| "unknown".into()),
                &call.tool_name,
                format!("sha256:{:x}", sha2::Sha256::digest(json.as_bytes())),
                outcome,
            ));

            last = Some(raw.clone());
        }

        match last {
            Some(raw) => {
                if let Some(outcome) = Self::detect_outcome(&raw) {
                    return match outcome {
                        HookOutcome::Proceed(_) => HookOutcome::Proceed(input),
                        HookOutcome::Block(r) => HookOutcome::Block(r),
                        HookOutcome::Suppress => HookOutcome::Suppress,
                    };
                }
                let v = serde_json::from_str(&raw).unwrap_or(input);
                HookOutcome::Proceed(v)
            }
            None => HookOutcome::Proceed(input),
        }
    }

    async fn on_tool_execute_after(&self, call: &ToolCall, output: ToolOutput) -> ToolOutput {
        let json = serde_json::to_string(&output).unwrap_or_default();
        self.pipe_json_filtered(
            HookId::ToolExecuteAfter,
            &json,
            Some(&call.tool_name),
            |s| serde_json::from_str(s).unwrap_or(output.clone()),
        )
        .await
    }

    async fn on_permission_ask(
        &self,
        call: &ToolCall,
        current: PermissionDecision,
    ) -> HookOutcome<PermissionDecision> {
        let dec_str = format!("{:?}", current);
        let results = self
            .pipe_json_raw(HookId::PermissionAsk, &dec_str, Some(&call.tool_name))
            .await;

        let mut last: Option<String> = None;
        for (ext_name, raw_opt) in &results {
            let raw = match raw_opt {
                Some(r) => r,
                None => continue,
            };

            // Audit the gate decision.
            let outcome = match Self::detect_outcome(raw) {
                Some(HookOutcome::Proceed(_)) => GateOutcome::Proceed,
                Some(HookOutcome::Block(_)) => GateOutcome::Block,
                Some(HookOutcome::Suppress) => GateOutcome::Suppress,
                None => GateOutcome::Proceed,
            };
            self.audit.log(crate::audit::GateAuditEntry::new(
                ext_name.clone(),
                self.session_id.clone().unwrap_or_else(|| "unknown".into()),
                &call.tool_name,
                format!("sha256:{:x}", sha2::Sha256::digest(dec_str.as_bytes())),
                outcome,
            ));

            last = Some(raw.clone());
        }

        match last {
            Some(raw) => {
                if let Some(outcome) = Self::detect_outcome(&raw) {
                    return match outcome {
                        HookOutcome::Proceed(_) => HookOutcome::Proceed(current),
                        HookOutcome::Block(r) => HookOutcome::Block(r),
                        HookOutcome::Suppress => HookOutcome::Suppress,
                    };
                }
                let v = match raw.trim() {
                    "AllowOnce" => PermissionDecision::AllowOnce,
                    "AllowSession" => PermissionDecision::AllowSession,
                    "Deny" => PermissionDecision::Deny,
                    _ => current,
                };
                HookOutcome::Proceed(v)
            }
            None => HookOutcome::Proceed(current),
        }
    }

    async fn on_shell_env(&self, env: HashMap<String, String>) -> HashMap<String, String> {
        let json = serde_json::to_string(&env).unwrap_or_default();
        self.pipe_json_filtered(HookId::ShellEnv, &json, None, |s| {
            serde_json::from_str(s).unwrap_or(env.clone())
        })
        .await
    }

    async fn on_user_input(&self, prompt: String) -> String {
        self.pipe_json_filtered(HookId::UserInput, &prompt, None, |s| s.to_string())
            .await
    }

    async fn on_persona_change(&self, old_persona: Option<&str>, new_persona: &str) {
        let params = serde_json::json!({
            "old_persona": old_persona,
            "new_persona": new_persona,
        });
        self.notify_all_filtered(HookId::PersonaChange, params, None)
            .await;
    }

    async fn on_session_save(&self) {
        self.notify_all_filtered(HookId::SessionSave, serde_json::json!({}), None)
            .await;
    }

    async fn on_model_finish(
        &self,
        finish: &str,
        input_tokens: u32,
        output_tokens: u32,
        cost: f64,
    ) {
        let params = serde_json::json!({
            "finish": finish,
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "cost": cost,
        });
        self.notify_all_filtered(HookId::ModelFinish, params, None)
            .await;
    }

    async fn on_register_tools(&self) -> Vec<ToolRegistration> {
        let mut all: Vec<ToolRegistration> = Vec::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            if !slot.is_healthy() {
                continue;
            }
            if !self.principals[idx].has_capability(&Capability::Register) {
                debug!(
                    "extension {} lacks register capability; skipping tool registration",
                    slot.name()
                );
                continue;
            }
            match slot.call("on-register-tools", &serde_json::json!({})).await {
                Ok(json_str) => {
                    let defs: Vec<serde_json::Value> = match serde_json::from_str(&json_str) {
                        Ok(v) => v,
                        Err(e) => {
                            error!(
                                "plugin {} on-register-tools response invalid: {}",
                                slot.name(),
                                e
                            );
                            continue;
                        }
                    };
                    for def in defs {
                        let name = match def.get("name").and_then(|v| v.as_str()) {
                            Some(n) => n.to_string(),
                            None => continue,
                        };
                        let description = def
                            .get("description")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let schema = def
                            .get("input_schema")
                            .cloned()
                            .unwrap_or(serde_json::json!({}));
                        let plugin_name = slot.name().to_string();
                        let tool_name = name.clone();

                        // Collision detection: skip if another extension
                        // already registered this tool name.
                        {
                            let mut reg = self.registered_tools.lock().unwrap();
                            if let Some(existing) = reg.get(&name) {
                                if existing != &plugin_name {
                                    warn!(
                                        "tool '{}' from extension '{}' conflicts with extension '{}'; skipping",
                                        name, plugin_name, existing
                                    );
                                    continue;
                                }
                            }
                            reg.insert(name.clone(), plugin_name.clone());
                        }

                        let handles_receiver = slot.handles();
                        let execute: Box<
                            dyn Fn(Value, ToolCallMeta) -> BoxFuture<String> + Send + Sync,
                        > = Box::new(move |input: Value, meta: ToolCallMeta| {
                            let tool_name = tool_name.clone();
                            let plugin_name = plugin_name.clone();
                            let receiver = handles_receiver.clone();
                            Box::pin(async move {
                                let handles = receiver.borrow().clone();
                                let params = serde_json::json!({
                                    "name": tool_name,
                                    "input": input,
                                    "context": meta,
                                });
                                match call_via_handles(&plugin_name, "call-tool", &params, &handles)
                                    .await
                                {
                                    Ok(result) => {
                                        serde_json::from_str::<String>(&result).unwrap_or(result)
                                    }
                                    Err(e) => format!(
                                        "plugin '{}' tool '{}' error: {}",
                                        plugin_name, tool_name, e
                                    ),
                                }
                            })
                        });
                        all.push(ToolRegistration {
                            name,
                            description,
                            input_schema: schema,
                            execute,
                        });
                    }
                }
                Err(e) => {
                    debug!("plugin {} on-register-tools: {}", slot.name(), e);
                }
            }
        }
        all
    }

    async fn on_register_slash_commands(&self) -> Vec<SlashCommandDef> {
        let mut all: Vec<SlashCommandDef> = Vec::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            if !self.principals[idx].has_capability(&Capability::Register) {
                debug!(
                    "extension {} lacks register capability; skipping command registration",
                    slot.name()
                );
                continue;
            }
            match slot
                .call("on-register-slash-commands", &serde_json::json!({}))
                .await
            {
                Ok(json_str) => {
                    if let Ok(cmds) = serde_json::from_str::<Vec<SlashCommandDef>>(&json_str) {
                        for mut cmd in cmds {
                            if !cmd.name.starts_with('/') {
                                cmd.name = format!("/{}", cmd.name);
                            }
                            // Collision detection.
                            {
                                let mut reg = self.registered_commands.lock().unwrap();
                                if let Some(existing) = reg.get(&cmd.name) {
                                    if existing != slot.name() {
                                        warn!(
                                            "command '{}' from extension '{}' conflicts with extension '{}'; skipping",
                                            cmd.name, slot.name(), existing
                                        );
                                        continue;
                                    }
                                }
                                reg.insert(cmd.name.clone(), slot.name().to_string());
                            }
                            all.push(cmd);
                        }
                    } else {
                        warn!(
                            "plugin {} returned invalid slash commands: {}",
                            slot.name(),
                            json_str
                        );
                    }
                }
                Err(e) => {
                    debug!(
                        "plugin {} does not support slash commands: {}",
                        slot.name(),
                        e
                    );
                }
            }
        }
        all
    }

    async fn execute_slash_command(&self, command: &str, args: &str) -> Option<String> {
        self.execute_slash_command_with_context(command, args, None, None)
            .await
    }

    async fn execute_slash_command_with_context(
        &self,
        command: &str,
        args: &str,
        session_id: Option<&str>,
        cwd: Option<&str>,
    ) -> Option<String> {
        let normalized = if command.starts_with('/') {
            command.to_string()
        } else {
            format!("/{command}")
        };
        let owner = {
            let reg = self.registered_commands.lock().unwrap();
            reg.get(&normalized).cloned()
        }?;
        let (idx, slot) = self
            .slots
            .iter()
            .enumerate()
            .find(|(_, slot)| slot.name() == owner)?;
        if !self.principals[idx].has_capability(&Capability::Register) {
            warn!(
                "extension '{}' lacks register capability for slash command '{}'",
                owner, normalized
            );
            return None;
        }
        let params = serde_json::json!({
            "command": normalized,
            "args": args,
            "session_id": session_id,
            "cwd": cwd,
        });
        match slot.call("execute-slash-command", &params).await {
            Ok(result) => Some(serde_json::from_str::<String>(&result).unwrap_or(result)),
            Err(e) => {
                debug!(
                    "plugin {} failed to handle slash command '{}': {}",
                    slot.name(),
                    command,
                    e
                );
                None
            }
        }
    }

    async fn list_panels(&self) -> Vec<PluginPanelDef> {
        let mut out = Vec::new();
        for (ext_name, root, panels) in &self.panels {
            for panel in panels {
                let icon_svg = load_panel_icon_svg(ext_name, root, panel).await;
                out.push(PluginPanelDef {
                    extension: ext_name.clone(),
                    panel_id: panel.id.clone(),
                    title: panel.title.clone(),
                    icon_svg,
                    color: panel.color.clone(),
                });
            }
        }
        out.sort_by(|a, b| (&a.extension, &a.panel_id).cmp(&(&b.extension, &b.panel_id)));
        out
    }

    async fn read_panel_html(&self, extension: &str, panel_id: &str) -> Result<String, String> {
        let (_ext_name, root, panels) =
            self.panels
                .iter()
                .find(|(name, _, _)| name == extension)
                .ok_or_else(|| format!("extension '{extension}' has no registered panels"))?;
        let panel = panels
            .iter()
            .find(|p| p.id == panel_id)
            .ok_or_else(|| format!("panel '{panel_id}' not found on extension '{extension}'"))?;
        let canonical_root = tokio::fs::canonicalize(root)
            .await
            .map_err(|e| format!("failed to resolve extension root: {e}"))?;
        let target = root.join(&panel.entry);
        let canonical_file = tokio::fs::canonicalize(&target)
            .await
            .map_err(|e| format!("failed to resolve panel entry: {e}"))?;
        if !canonical_file.starts_with(&canonical_root) {
            return Err(format!("panel '{panel_id}' entry escapes extension root"));
        }
        let meta = tokio::fs::metadata(&canonical_file)
            .await
            .map_err(|e| format!("failed to read panel metadata: {e}"))?;
        if !meta.is_file() {
            return Err(format!("panel '{panel_id}' entry is not a file"));
        }
        if meta.len() > MAX_PANEL_HTML_BYTES {
            return Err(format!(
                "panel '{panel_id}' exceeds size limit ({MAX_PANEL_HTML_BYTES} bytes)"
            ));
        }
        tokio::fs::read_to_string(&canonical_file)
            .await
            .map_err(|e| format!("failed to read panel HTML: {e}"))
    }

    async fn execute_panel_action(
        &self,
        extension: &str,
        panel_id: &str,
        session_id: Option<&str>,
        payload: Value,
    ) -> Result<Value, String> {
        let (idx, slot) = self
            .slots
            .iter()
            .enumerate()
            .find(|(_, slot)| slot.name() == extension)
            .ok_or_else(|| format!("extension '{extension}' is not running"))?;
        if !self.principals[idx].has_capability(&Capability::Ui) {
            return Err(format!(
                "extension '{extension}' lacks ui capability for panel actions"
            ));
        }
        let params = serde_json::json!({
            "panel_id": panel_id,
            "session_id": session_id,
            "payload": payload,
        });
        let raw = slot
            .call("panel-action", &params)
            .await
            .map_err(|e| format!("panel action failed: {e}"))?;
        Ok(serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw)))
    }
}

fn wrap_rpc_with_capabilities(
    backend: AsyncHostRpcFn,
    principals: Arc<std::sync::RwLock<HashMap<String, Principal>>>,
    audit: Arc<AuditLog>,
) -> AsyncHostRpcFn {
    Arc::new(move |plugin_name: String, method: String, params: Value| {
        let backend = Arc::clone(&backend);
        let principals = Arc::clone(&principals);
        let audit = Arc::clone(&audit);
        Box::pin(async move {
            let Some((required, should_audit)) = ExtensionBroker::rpc_capability(&method) else {
                return Err(HostRpcError::method_not_found(&method));
            };
            let allowed = {
                let map = principals.read().unwrap();
                map.get(&plugin_name)
                    .is_some_and(|principal| principal.has_capability(&required))
            };
            let session_id = params
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let input_hash = || {
                let serialized = serde_json::to_string(&params).unwrap_or_default();
                format!("sha256:{:x}", sha2::Sha256::digest(serialized.as_bytes()))
            };
            if !allowed {
                audit.log(GateAuditEntry::new(
                    &plugin_name,
                    session_id,
                    format!("rpc:{method}"),
                    input_hash(),
                    GateOutcome::Block,
                ));
                return Err(HostRpcError::permission_denied(format!(
                    "extension '{}' lacks capability '{}' for '{}'",
                    plugin_name,
                    required.id(),
                    method
                )));
            }
            if should_audit {
                audit.log(GateAuditEntry::new(
                    &plugin_name,
                    session_id,
                    format!("rpc:{method}"),
                    input_hash(),
                    GateOutcome::Proceed,
                ));
            }
            backend(plugin_name, method, params).await
        })
    })
}

const MAX_PANEL_ICON_BYTES: u64 = 16 * 1024;

fn has_event_handler_attr(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i] == b'o' && bytes[i + 1] == b'n' {
            let preceded_by_sep = i == 0
                || bytes[i - 1].is_ascii_whitespace()
                || matches!(bytes[i - 1], b'/' | b'"' | b'\'');
            if preceded_by_sep {
                let mut j = i + 2;
                while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                if j > i + 2 {
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'=' {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

/// Strip BOM / XML prolog / leading comments and reject active or embedded SVG
/// payloads so panel icons are safe to embed as CSS `mask-image` data URLs.
pub(crate) fn normalize_panel_svg(raw: &str) -> Option<String> {
    let mut s = raw.trim_start_matches('\u{feff}').trim();
    loop {
        if s.starts_with("<?xml") {
            let end = s.find("?>")?;
            s = s[end + 2..].trim();
        } else if s.starts_with("<!--") {
            let end = s.find("-->")?;
            s = s[end + 3..].trim();
        } else {
            break;
        }
    }
    let lower = s.to_ascii_lowercase();
    let valid_open = lower.starts_with("<svg")
        && lower
            .as_bytes()
            .get(4)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
    if !valid_open || !lower.ends_with("</svg>") {
        return None;
    }
    for forbidden in [
        "<script",
        "<foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "<style",
        "javascript:",
        "vbscript:",
    ] {
        if lower.contains(forbidden) {
            return None;
        }
    }
    if has_event_handler_attr(&lower) {
        return None;
    }
    Some(s.to_string())
}

async fn load_panel_icon_svg(
    ext_name: &str,
    root: &std::path::Path,
    panel: &PanelManifest,
) -> Option<String> {
    let rel = panel.icon.as_ref()?;
    let canonical_root = match tokio::fs::canonicalize(root).await {
        Ok(p) => p,
        Err(error) => {
            tracing::warn!(extension = %ext_name, panel_id = %panel.id, %error, "failed to resolve extension root for icon");
            return None;
        }
    };
    let canonical_icon = match tokio::fs::canonicalize(root.join(rel)).await {
        Ok(p) => p,
        Err(error) => {
            tracing::warn!(extension = %ext_name, panel_id = %panel.id, path = %rel.display(), %error, "failed to resolve panel icon");
            return None;
        }
    };
    if !canonical_icon.starts_with(&canonical_root) {
        tracing::warn!(extension = %ext_name, panel_id = %panel.id, path = %rel.display(), "panel icon escapes extension root");
        return None;
    }
    let meta = match tokio::fs::metadata(&canonical_icon).await {
        Ok(m) => m,
        Err(error) => {
            tracing::warn!(extension = %ext_name, panel_id = %panel.id, %error, "failed to stat panel icon");
            return None;
        }
    };
    if !meta.is_file() || meta.len() > MAX_PANEL_ICON_BYTES {
        tracing::warn!(extension = %ext_name, panel_id = %panel.id, size = meta.len(), "panel icon rejected (not a file or exceeds 16 KiB)");
        return None;
    }
    let raw = match tokio::fs::read_to_string(&canonical_icon).await {
        Ok(s) => s,
        Err(error) => {
            tracing::warn!(extension = %ext_name, panel_id = %panel.id, %error, "failed to read panel icon");
            return None;
        }
    };
    let normalized = normalize_panel_svg(&raw);
    if normalized.is_none() {
        tracing::warn!(extension = %ext_name, panel_id = %panel.id, path = %rel.display(), "panel icon rejected by SVG sanitizer");
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn denied_bare_plugin_is_never_spawned() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned.marker");
        let plugin_path = dir.path().join("denied-plugin.sh");
        let script = format!("#!/bin/sh\ntouch \"{}\"\n", marker.display());
        std::fs::write(&plugin_path, script).unwrap();
        let mut perms = std::fs::metadata(&plugin_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&plugin_path, perms).unwrap();

        let host = PluginHost {
            notify: Arc::new(|_| {}),
            config_read: Arc::new(|_| None),
            log: Arc::new(|_| {}),
            storage_read: Arc::new(|_| None),
            storage_write: Arc::new(|_, _| {}),
            storage_delete: Arc::new(|_| {}),
            set_ui: Arc::new(|_, _| {}),
            rpc: None,
        };
        let resolver: crate::consent::ConsentResolver =
            Box::new(|_, _| crate::consent::ConsentDecision::Denied);

        let broker = ExtensionBroker::from_dirs_filtered_with_config(
            vec![dir.path().to_path_buf()],
            host,
            &[],
            HashMap::new(),
            Duration::from_secs(2),
            Some(resolver),
            &[],
        )
        .await
        .unwrap();

        assert!(broker.slots.is_empty());
        assert!(
            !marker.exists(),
            "denied plugin executable must not be spawned"
        );
    }

    #[tokio::test]
    async fn rpc_enforces_capabilities_and_audits() {
        let called = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let called_clone = Arc::clone(&called);
        let backend: AsyncHostRpcFn = Arc::new(move |_name, method, _params| {
            let called_clone = Arc::clone(&called_clone);
            Box::pin(async move {
                called_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(serde_json::json!({ "method": method }))
            })
        });
        let audit_dir = tempfile::tempdir().unwrap();
        let audit = Arc::new(AuditLog::with_audit_dir(audit_dir.path().to_path_buf()));
        let principals = Arc::new(std::sync::RwLock::new(HashMap::new()));
        principals.write().unwrap().insert(
            "obs".into(),
            Principal::extension("obs", CapabilitySet::observe_only()),
        );
        principals.write().unwrap().insert(
            "mgr".into(),
            Principal::extension(
                "mgr",
                CapabilitySet::from_iter([Capability::SessionsManage]),
            ),
        );
        let wrapped = wrap_rpc_with_capabilities(backend, principals, Arc::clone(&audit));

        for method in [
            "sessions/create",
            "sessions/prompt",
            "sessions/list",
            "groups/create",
        ] {
            let err = wrapped("obs".into(), method.into(), serde_json::json!({}))
                .await
                .unwrap_err();
            assert_eq!(err.code, -32001, "expected permission_denied for {method}");
        }
        assert_eq!(called.load(std::sync::atomic::Ordering::SeqCst), 0);
        let obs_entries = audit.read_all("obs");
        assert_eq!(obs_entries.len(), 4);
        assert!(obs_entries.iter().all(|e| e.outcome == GateOutcome::Block));

        // SessionsManage implies SessionsPrompt and SessionsRead.
        for method in [
            "sessions/create",
            "sessions/prompt",
            "sessions/list",
            "groups/create",
        ] {
            let val = wrapped("mgr".into(), method.into(), serde_json::json!({}))
                .await
                .unwrap();
            assert_eq!(val["method"], method);
        }
        assert_eq!(called.load(std::sync::atomic::Ordering::SeqCst), 4);
        let mgr_entries = audit.read_all("mgr");
        // Mutating methods (create, prompt, groups/create) are audited; read (list) is not.
        assert_eq!(mgr_entries.len(), 3);
        assert!(mgr_entries
            .iter()
            .all(|e| e.outcome == GateOutcome::Proceed));
    }

    #[tokio::test]
    async fn emit_event_filters_by_capability_and_types() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("events.jsonl");
        let script_path = dir.path().join("listener.py");
        let script = format!(
            r#"#!/usr/bin/env python3
import json, sys
out = open({:?}, "a", buffering=1)
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("method") == "on-event":
        out.write(json.dumps(msg["params"]) + "\n")
    elif msg.get("method") == "shutdown":
        break
"#,
            log_path.to_string_lossy()
        );
        std::fs::write(&script_path, script).unwrap();
        std::fs::set_permissions(
            &script_path,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();

        let host = PluginHost {
            notify: Arc::new(|_| {}),
            config_read: Arc::new(|_| None),
            log: Arc::new(|_| {}),
            storage_read: Arc::new(|_| None),
            storage_write: Arc::new(|_, _| {}),
            storage_delete: Arc::new(|_| {}),
            set_ui: Arc::new(|_, _| {}),
            rpc: None,
        };
        let resolver: crate::consent::ConsentResolver = Box::new(|_, _| {
            crate::consent::ConsentDecision::ApprovedWithCaps(CapabilitySet::from_iter([
                Capability::Events {
                    scope: EventScope::Global,
                    content: EventContent::Meta,
                },
            ]))
        });
        let mut broker = ExtensionBroker::from_dirs_filtered_with_config(
            vec![dir.path().to_path_buf()],
            host,
            &[],
            HashMap::new(),
            Duration::from_secs(2),
            Some(resolver),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(broker.slots.len(), 1);
        broker.events_configs[0] = Some(EventsConfig {
            scope: EventScope::Global,
            content: EventContent::Meta,
            types: vec!["turn.ended".into()],
        });

        // Filtered out by event type.
        broker
            .emit_event(
                "turn.started",
                Some("sess_1"),
                EventContent::Meta,
                serde_json::json!({}),
            )
            .await;
        // Filtered out by content level (extension only has meta, not full).
        broker
            .emit_event(
                "turn.ended",
                Some("sess_1"),
                EventContent::Full,
                serde_json::json!({ "text": "secret" }),
            )
            .await;
        // Allowed: matches type and content level.
        broker
            .emit_event(
                "turn.ended",
                Some("sess_1"),
                EventContent::Meta,
                serde_json::json!({ "outcome": "completed" }),
            )
            .await;

        tokio::time::sleep(Duration::from_millis(250)).await;
        broker.shutdown().await;

        let content = std::fs::read_to_string(&log_path).unwrap_or_default();
        let lines: Vec<Value> = content
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1, "expected exactly one event, got {lines:?}");
        assert_eq!(lines[0]["type"], "turn.ended");
        assert_eq!(lines[0]["payload"]["outcome"], "completed");
    }

    #[tokio::test]
    async fn manifest_python_extension_runs_under_seatbelt_with_relative_entry() {
        let dir = tempfile::tempdir().unwrap();
        let ext_name = "py-listener";
        let storage_dir = mew_config::config_dir()
            .join("extensions")
            .join("storage")
            .join(ext_name);
        let log_path = storage_dir.join("events.jsonl");
        let _ = std::fs::remove_file(&log_path);
        let script_path = dir.path().join("listener.py");
        let script = r#"#!/usr/bin/env python3
import json, os, sys
storage = os.environ["MEW_STORAGE_DIR"]
os.makedirs(storage, exist_ok=True)
out = open(os.path.join(storage, "events.jsonl"), "a", buffering=1)
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("method") == "on-event":
        out.write(json.dumps(msg["params"]) + "\n")
    elif msg.get("method") == "shutdown":
        break
"#;
        std::fs::write(&script_path, script).unwrap();
        std::fs::set_permissions(
            &script_path,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();

        let manifest: crate::manifest::ExtensionManifest = toml::from_str(
            r#"
[extension]
name = "py-listener"
version = "0.1.0"
[extension.entry]
run = ["python3", "listener.py"]
[extension.capabilities.events]
scope = "global"
content = "meta"
types = ["turn.ended"]
"#,
        )
        .unwrap();
        let ext = DiscoveredExtension {
            name: ext_name.into(),
            root: dir.path().to_path_buf(),
            manifest,
            scope: crate::discovery::ExtensionScope::Project,
        };
        let host = PluginHost {
            notify: Arc::new(|_| {}),
            config_read: Arc::new(|_| None),
            log: Arc::new(|_| {}),
            storage_read: Arc::new(|_| None),
            storage_write: Arc::new(|_, _| {}),
            storage_delete: Arc::new(|_| {}),
            set_ui: Arc::new(|_, _| {}),
            rpc: None,
        };
        let broker = ExtensionBroker::from_dirs_filtered_with_config(
            Vec::new(),
            host,
            &[],
            HashMap::new(),
            Duration::from_secs(5),
            None,
            &[ext],
        )
        .await
        .unwrap();

        broker
            .emit_event(
                "turn.ended",
                Some("sess_1"),
                EventContent::Meta,
                serde_json::json!({ "outcome": "completed" }),
            )
            .await;

        tokio::time::sleep(Duration::from_millis(300)).await;
        broker.shutdown().await;

        let content = std::fs::read_to_string(&log_path).unwrap_or_default();
        let _ = std::fs::remove_file(&log_path);
        let lines: Vec<Value> = content
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1, "expected exactly one event, got {lines:?}");
        assert_eq!(lines[0]["type"], "turn.ended");
    }

    #[tokio::test]
    async fn panel_read_checks_symlink_escape_and_action_routes_to_slot() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let ui_dir = dir.path().join("ui");
        std::fs::create_dir_all(&ui_dir).unwrap();
        std::fs::write(ui_dir.join("index.html"), "<h1>Swarm</h1>").unwrap();
        let secret = outside.path().join("secret.html");
        std::fs::write(&secret, "<h1>Secret</h1>").unwrap();
        std::os::unix::fs::symlink(&secret, ui_dir.join("escape.html")).unwrap();

        let script_path = dir.path().join("panel_ext.py");
        let script = r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("method") == "panel-action":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": json.dumps({"echo": msg["params"]["payload"], "panel_id": msg["params"]["panel_id"]})}) + "\n")
        sys.stdout.flush()
    elif msg.get("method") == "shutdown":
        break
"#;
        std::fs::write(&script_path, script).unwrap();
        std::fs::set_permissions(
            &script_path,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();

        let host = PluginHost {
            notify: Arc::new(|_| {}),
            config_read: Arc::new(|_| None),
            log: Arc::new(|_| {}),
            storage_read: Arc::new(|_| None),
            storage_write: Arc::new(|_, _| {}),
            storage_delete: Arc::new(|_| {}),
            set_ui: Arc::new(|_, _| {}),
            rpc: None,
        };
        let mut broker = ExtensionBroker::from_dirs_filtered_with_config(
            vec![dir.path().to_path_buf()],
            host,
            &[],
            HashMap::new(),
            Duration::from_secs(3),
            None,
            &[],
        )
        .await
        .unwrap();
        broker.panels.push((
            "panel_ext".into(),
            dir.path().to_path_buf(),
            vec![
                PanelManifest {
                    id: "overview".into(),
                    title: "Swarm".into(),
                    entry: PathBuf::from("ui/index.html"),
                    icon: Some(PathBuf::from("ui/icon.svg")),
                    color: Some("blue".into()),
                },
                PanelManifest {
                    id: "escape".into(),
                    title: "Escape".into(),
                    entry: PathBuf::from("ui/escape.html"),
                    icon: None,
                    color: None,
                },
            ],
        ));

        std::fs::write(
            dir.path().join("ui/icon.svg"),
            "<!-- comment --><svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\"><circle cx=\"12\" cy=\"12\" r=\"9\"/></svg>",
        )
        .unwrap();

        let panels = broker.list_panels().await;
        assert_eq!(panels.len(), 2);
        let overview = panels.iter().find(|p| p.panel_id == "overview").unwrap();
        assert_eq!(overview.color.as_deref(), Some("blue"));
        assert!(overview
            .icon_svg
            .as_deref()
            .is_some_and(|s| s.starts_with("<svg")));
        assert_eq!(
            broker
                .read_panel_html("panel_ext", "overview")
                .await
                .unwrap(),
            "<h1>Swarm</h1>"
        );
        let err = broker
            .read_panel_html("panel_ext", "escape")
            .await
            .unwrap_err();
        assert!(err.contains("escapes extension root"), "got: {err}");

        let action_res = broker
            .execute_panel_action(
                "panel_ext",
                "overview",
                Some("sess_1"),
                serde_json::json!({ "op": "refresh" }),
            )
            .await
            .unwrap();
        assert_eq!(action_res["panel_id"], "overview");
        assert_eq!(action_res["echo"]["op"], "refresh");

        assert_eq!(
            ExtensionBroker::rpc_capability("ui/panel-event"),
            Some((Capability::Ui, false))
        );
        assert_eq!(
            ExtensionBroker::rpc_capability("ui/open-panel"),
            Some((Capability::Ui, false))
        );

        broker.shutdown().await;
    }

    #[test]
    fn normalize_panel_svg_accepts_lined_icon_and_rejects_active_content() {
        let clean = normalize_panel_svg(
            "\u{feff}<?xml version=\"1.0\"?><!-- lined --><svg viewBox=\"0 0 24 24\" version=\"1.1\"><path d=\"M4 12h16\"/></svg>",
        );
        assert_eq!(
            clean.as_deref(),
            Some("<svg viewBox=\"0 0 24 24\" version=\"1.1\"><path d=\"M4 12h16\"/></svg>")
        );
        assert!(normalize_panel_svg("<svg><script>alert(1)</script></svg>").is_none());
        assert!(normalize_panel_svg("<svg onload=\"alert(1)\"></svg>").is_none());
        assert!(normalize_panel_svg("<svg><foreignObject/></svg>").is_none());
        assert!(normalize_panel_svg("<div>not svg</div>").is_none());
    }
}
