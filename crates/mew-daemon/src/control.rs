//! Programmatic daemon control handle for host RPCs (e.g. extensions).

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use mew_protocol::{ServerMessage, SessionInfo, SessionState};
use tokio::sync::watch;

use crate::groups::GroupsStore;
use crate::session::SessionManager;
use crate::{change_session_model, spawn_detached_prompt_turn, ThinkingSetter};

/// Callback invoked by `mew-daemon` on lifecycle events for extensions.
/// Arguments: `(event_type, session_id, payload)`.
pub type DaemonEventCallback = Arc<dyn Fn(String, Option<String>, serde_json::Value) + Send + Sync>;

/// Parameters for programmatic session creation via `DaemonControl::create_session`.
#[derive(Debug, Clone, Default)]
pub struct CreateSessionOpts {
    pub cwd: Option<PathBuf>,
    pub group_id: Option<String>,
    pub title: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub persona: Option<String>,
    pub thinking_variant: Option<String>,
    pub permission_mode: Option<String>,
    pub parent_session_id: Option<String>,
}

/// Cloneable control handle wrapping `SessionManager` and `GroupsStore`.
///
/// Exposed by `DaemonServer::control()` so external crates (like the
/// `mew` binary wiring `ExtensionBroker`) can fulfill capability-gated
/// `sessions/*` and `groups/*` RPCs without coupling `mew-ext-broker` to
/// `mew-daemon`.
#[derive(Clone)]
pub struct DaemonControl {
    session_manager: Arc<SessionManager>,
    groups_store: Arc<GroupsStore>,
    thinking_setter: Option<ThinkingSetter>,
    auto_title_enabled: watch::Receiver<bool>,
}

impl DaemonControl {
    pub(crate) fn new(
        session_manager: Arc<SessionManager>,
        groups_store: Arc<GroupsStore>,
        thinking_setter: Option<ThinkingSetter>,
        auto_title_enabled: watch::Receiver<bool>,
    ) -> Self {
        Self {
            session_manager,
            groups_store,
            thinking_setter,
            auto_title_enabled,
        }
    }

    pub async fn list_sessions(&self, group_id: Option<&str>) -> Vec<SessionInfo> {
        let mut sessions = self.session_manager.list_including_children().await;
        if let Some(group_id) = group_id {
            sessions.retain(|s| s.group_id.as_deref() == Some(group_id));
        }
        sessions
    }

    pub async fn get_session(&self, session_id: &str) -> Option<(SessionInfo, SessionState)> {
        let info = self.session_manager.get_session_info(session_id).await?;
        let state = info.state;
        Some((info, state))
    }

    pub async fn create_session(&self, opts: CreateSessionOpts) -> Result<String> {
        if opts.permission_mode.as_deref() == Some("dangerous") {
            anyhow::bail!("extensions cannot create sessions in dangerous permission mode");
        }
        let cwd = opts.cwd.or_else(|| std::env::current_dir().ok());
        if let Some(ref cwd_path) = cwd {
            let meta = tokio::fs::metadata(cwd_path)
                .await
                .with_context(|| format!("session cwd does not exist: {}", cwd_path.display()))?;
            anyhow::ensure!(
                meta.is_dir(),
                "session cwd is not a directory: {}",
                cwd_path.display()
            );
        }
        if let Some(ref group_id) = opts.group_id {
            anyhow::ensure!(
                self.groups_store.contains(group_id).await,
                "session group not found: {group_id}"
            );
        }

        let parent_meta = if let Some(ref parent_id) = opts.parent_session_id {
            let meta = mew_session::Meta::read(&self.session_manager.session_dir, parent_id)
                .await
                .context("failed to read parent session metadata")?;
            let Some(meta) = meta else {
                anyhow::bail!("parent session not found: {parent_id}");
            };
            Some((parent_id.clone(), meta.depth))
        } else {
            None
        };

        // Resolve permission mode: explicit override > parent session > "standard".
        let parent_permission_mode = if let Some((ref parent_id, _)) = parent_meta {
            if let Ok(parent) = self.session_manager.attach(parent_id).await {
                let agent = parent.agent.lock().await;
                Some(agent.permission_mode().id().to_string())
            } else {
                None
            }
        } else {
            None
        };

        let has_policy_override = opts.provider.is_some()
            || opts.model.is_some()
            || opts.persona.is_some()
            || opts.thinking_variant.is_some()
            || opts.permission_mode.is_some()
            || parent_permission_mode.is_some();

        let policy_override = if has_policy_override {
            let base = self.session_manager.read_session_defaults().await?;
            let mut policy = base.unwrap_or_else(|| mew_session::SessionPolicy {
                model: None,
                provider: None,
                persona: None,
                thinking_variant: None,
                permission_mode: "standard".to_string(),
            });
            if opts.provider.is_some() {
                policy.provider = opts.provider;
            }
            if opts.model.is_some() {
                policy.model = opts.model;
            }
            if opts.persona.is_some() {
                policy.persona = opts.persona;
            }
            if opts.thinking_variant.is_some() {
                policy.thinking_variant = opts.thinking_variant;
            }
            policy.permission_mode = opts
                .permission_mode
                .or(parent_permission_mode)
                .unwrap_or_else(|| "standard".to_string());
            Some(policy)
        } else {
            None
        };

        let session = self
            .session_manager
            .create_with_policy(cwd, false, policy_override)
            .await?;
        let session_id = session.id.clone();

        let is_child = parent_meta.is_some();
        let setup_res: Result<()> = async {
            if let Some(group_id) = opts.group_id {
                let gid = group_id.clone();
                self.session_manager
                    .update_metadata(&session_id, move |meta| meta.group_id = Some(gid))
                    .await
                    .context("failed to store session group")?;
                self.groups_store
                    .assign_session(&session_id, Some(group_id))
                    .await
                    .context("failed to assign session group")?;
            }

            if let Some((parent_id, parent_depth)) = parent_meta {
                let child_depth = parent_depth.saturating_add(1).max(1);
                let pid = parent_id.clone();
                self.session_manager
                    .update_metadata(&session_id, move |meta| {
                        meta.parent_session_id = Some(pid);
                        meta.depth = child_depth;
                    })
                    .await
                    .context("failed to persist child session parent link")?;
                let cid = session_id.clone();
                self.session_manager
                    .update_metadata(&parent_id, move |meta| {
                        if !meta.children_session_ids.iter().any(|c| c == &cid) {
                            meta.children_session_ids.push(cid);
                        }
                    })
                    .await
                    .context("failed to register child session on parent")?;
            }
            Ok(())
        }
        .await;

        if let Err(e) = setup_res {
            drop(session);
            let _ = self
                .session_manager
                .delete_with_options(&session_id, None, None, true)
                .await;
            return Err(e);
        }

        if let Some(title) = opts.title {
            let t = title.clone();
            if self
                .session_manager
                .update_metadata(&session_id, move |meta| meta.custom_title = Some(t))
                .await
                .is_ok()
            {
                self.session_manager
                    .broadcast_title(&session_id, title)
                    .await;
            }
        }

        if !is_child {
            self.session_manager
                .broadcast_all(ServerMessage::SessionList {
                    sessions: self.session_manager.list().await,
                })
                .await;
        }

        Ok(session_id)
    }

    pub async fn set_model(
        &self,
        session_id: &str,
        provider: &str,
        model: &str,
        thinking_variant: Option<&str>,
    ) -> Result<()> {
        let session = self.session_manager.attach(session_id).await?;
        let switcher = self
            .session_manager
            .switcher
            .as_ref()
            .context("model switching not available")?;
        let _guard = session
            .turn_lock
            .try_lock()
            .map_err(|_| anyhow::anyhow!("cannot switch model while session is running"))?;
        let mut agent = session.agent.lock().await;
        let (new_provider, new_model, mut variant) =
            change_session_model(&session, &mut agent, switcher, provider, model, None).await?;
        if let Some(req_variant) = thinking_variant {
            if let Some(setter) = &self.thinking_setter {
                let resolved = setter(&mut agent, &new_model, req_variant)?;
                agent.set_active_thinking_variant(resolved.clone());
                session.save_policy(&session.policy(&agent).await).await?;
                variant = resolved;
            }
        }
        session
            .broadcast(ServerMessage::ModelSwitched {
                provider: new_provider,
                model: new_model,
            })
            .await;
        session
            .broadcast(ServerMessage::ThinkingVariantChanged { variant })
            .await;
        Ok(())
    }

    pub async fn delete_session(&self, session_id: &str) -> Result<()> {
        let is_top_level = self
            .session_manager
            .delete_with_options(session_id, None, None, true)
            .await
            .context("could not delete session")?;
        if is_top_level {
            self.session_manager
                .broadcast_all(ServerMessage::SessionList {
                    sessions: self.session_manager.list().await,
                })
                .await;
        }
        Ok(())
    }

    /// Start a prompt turn on `session_id` asynchronously and return a `turn_id`
    /// immediately without waiting for the turn to complete.
    pub async fn prompt_session(&self, session_id: &str, text: String) -> Result<String> {
        let session = self.session_manager.attach(session_id).await?;
        let turn_id = format!("turn_{}", ulid::Ulid::new());
        spawn_detached_prompt_turn(
            session,
            self.session_manager.clone(),
            text,
            *self.auto_title_enabled.borrow(),
        );
        Ok(turn_id)
    }

    pub async fn cancel_session(&self, session_id: &str) -> Result<()> {
        let session = self.session_manager.attach(session_id).await?;
        session.cancel_turn().await;
        Ok(())
    }

    pub async fn create_group(&self, name: String, color: Option<String>) -> Result<String> {
        let groups = self.groups_store.create_group(name, color).await?;
        let created_id = groups
            .last()
            .map(|g| g.id.clone())
            .context("created group missing from list")?;
        self.session_manager.broadcast_groups(groups).await;
        Ok(created_id)
    }

    pub async fn broadcast_panel_event(
        &self,
        extension: String,
        panel_id: String,
        session_id: Option<String>,
        payload: serde_json::Value,
    ) {
        self.session_manager
            .broadcast_all(ServerMessage::PluginPanelEvent {
                extension,
                panel_id,
                session_id,
                payload,
            })
            .await;
    }

    pub async fn list_models(&self) -> Vec<mew_protocol::ModelInfo> {
        const MODEL_LIST_TTL: std::time::Duration = std::time::Duration::from_secs(15);
        let Some(lister) = self.session_manager.lister.clone() else {
            return Vec::new();
        };
        {
            let cache = self.session_manager.model_list_cache.lock().await;
            if let Some((fetched_at, ref models)) = *cache {
                if fetched_at.elapsed() < MODEL_LIST_TTL {
                    return models.clone();
                }
            }
        }
        let models = tokio::task::spawn_blocking(move || lister().0)
            .await
            .unwrap_or_default();
        *self.session_manager.model_list_cache.lock().await =
            Some((std::time::Instant::now(), models.clone()));
        models
    }

    pub async fn broadcast_panel_status(
        &self,
        extension: String,
        panel_id: String,
        session_id: Option<String>,
        status: String,
        badge: Option<String>,
    ) {
        self.session_manager
            .broadcast_all(ServerMessage::PluginPanelStatus {
                extension,
                panel_id,
                session_id,
                status,
                badge,
            })
            .await;
    }

    pub async fn broadcast_panel_open(
        &self,
        extension: String,
        panel_id: String,
        session_id: Option<String>,
        title: Option<String>,
    ) {
        self.session_manager
            .broadcast_all(ServerMessage::PluginPanelOpen {
                extension,
                panel_id,
                session_id,
                title,
            })
            .await;
    }
}
