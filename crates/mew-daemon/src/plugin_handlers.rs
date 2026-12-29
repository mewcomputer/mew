//! Connection handlers for plugin commands, sandboxed panels, and persistent child sessions.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use mew_protocol::ServerMessage;
use tokio_util::sync::CancellationToken;

use crate::outbox::ClientSender;
use crate::session::{Session, SessionManager};
use crate::spawn_detached_prompt_turn;

pub(crate) async fn clear_subscribed_children(
    subscribed_children: &mut HashMap<String, Weak<Session>>,
    child_observer_id: u64,
) {
    for (_, weak) in subscribed_children.drain() {
        if let Some(child) = weak.upgrade() {
            child
                .child_observers
                .lock()
                .await
                .remove(&child_observer_id);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_subscribe_child_session(
    attached_session: Option<&Arc<Session>>,
    session_manager: &Arc<SessionManager>,
    subscribed_children: &mut HashMap<String, Weak<Session>>,
    child_observer_id: u64,
    client_tx: &ClientSender,
    session_id: String,
    child_session_id: String,
    subscribe: bool,
) {
    if !subscribe {
        if let Some(child) = subscribed_children
            .remove(&child_session_id)
            .and_then(|weak| weak.upgrade())
        {
            child
                .child_observers
                .lock()
                .await
                .remove(&child_observer_id);
        }
        return;
    }
    let Some(parent) = attached_session.filter(|parent| parent.id == session_id) else {
        tracing::debug!(%session_id, %child_session_id, "child session subscribe rejected: parent not attached");
        return;
    };
    if let Err(error) = parent.subagent_transcript_root(&child_session_id).await {
        tracing::debug!(%session_id, %child_session_id, %error, "child session subscribe rejected");
        return;
    }
    match session_manager.attach(&child_session_id).await {
        Ok(child) => {
            child
                .child_observers
                .lock()
                .await
                .insert(child_observer_id, (session_id, client_tx.clone()));
            subscribed_children.insert(child_session_id, Arc::downgrade(&child));
        }
        Err(error) => {
            tracing::debug!(%session_id, %child_session_id, %error, "child session subscribe attach failed");
        }
    }
}

pub(crate) async fn handle_prompt_child_session(
    attached_session: Option<&Arc<Session>>,
    session_manager: &Arc<SessionManager>,
    session_id: String,
    child_session_id: String,
    request_id: String,
    text: String,
) -> ServerMessage {
    let Some(parent) = attached_session.filter(|parent| parent.id == session_id) else {
        return ServerMessage::SubagentMessageReceipt {
            session_id,
            child_session_id,
            request_id,
            status: mew_protocol::PromptStatus::Rejected,
            message: Some("prompt requires the attached parent session".into()),
        };
    };
    if let Err(error) = parent.subagent_transcript_root(&child_session_id).await {
        return ServerMessage::SubagentMessageReceipt {
            session_id,
            child_session_id,
            request_id,
            status: mew_protocol::PromptStatus::Rejected,
            message: Some(format!("{error:#}")),
        };
    }
    if text.trim().is_empty() {
        return ServerMessage::SubagentMessageReceipt {
            session_id,
            child_session_id,
            request_id,
            status: mew_protocol::PromptStatus::Rejected,
            message: Some("message text cannot be empty".into()),
        };
    }
    match session_manager.attach(&child_session_id).await {
        Ok(child) => {
            spawn_detached_prompt_turn(
                child,
                Arc::clone(session_manager),
                text,
                *session_manager.auto_title_enabled.borrow(),
            );
            ServerMessage::SubagentMessageReceipt {
                session_id,
                child_session_id,
                request_id,
                status: mew_protocol::PromptStatus::Accepted,
                message: None,
            }
        }
        Err(error) => ServerMessage::SubagentMessageReceipt {
            session_id,
            child_session_id,
            request_id,
            status: mew_protocol::PromptStatus::Rejected,
            message: Some(format!("{error:#}")),
        },
    }
}

pub(crate) async fn handle_list_plugin_commands(
    session_manager: &Arc<SessionManager>,
) -> ServerMessage {
    let commands = match session_manager.extension_dispatcher.get() {
        Some(dispatcher) => dispatcher
            .on_register_slash_commands()
            .await
            .into_iter()
            .map(|cmd| {
                let name = if cmd.name.starts_with('/') {
                    cmd.name
                } else {
                    format!("/{}", cmd.name)
                };
                mew_protocol::PluginSlashCommand {
                    name,
                    description: cmd.description,
                }
            })
            .collect(),
        None => Vec::new(),
    };
    ServerMessage::PluginCommands { commands }
}

pub(crate) fn handle_execute_plugin_command(
    session_manager: &Arc<SessionManager>,
    client_tx: &ClientSender,
    connection_lifetime: &CancellationToken,
    session_id: String,
    name: String,
    args: String,
    request_id: String,
) -> Option<ServerMessage> {
    let Some(dispatcher) = session_manager.extension_dispatcher.get().cloned() else {
        return Some(ServerMessage::PluginCommandResult {
            session_id,
            request_id,
            output: None,
            error: Some("no extensions loaded".into()),
        });
    };
    let sm = Arc::clone(session_manager);
    let tx = client_tx.clone();
    let lifetime = connection_lifetime.clone();
    tokio::spawn(async move {
        let cwd = sm
            .session_cwd(&session_id)
            .await
            .map(|p| p.to_string_lossy().into_owned());
        let normalized = if name.starts_with('/') {
            name
        } else {
            format!("/{name}")
        };
        let output = tokio::select! {
            out = dispatcher.execute_slash_command_with_context(
                &normalized,
                &args,
                Some(&session_id),
                cwd.as_deref(),
            ) => out,
            _ = lifetime.cancelled() => return,
        };
        let error = if output.is_none() {
            Some(format!("plugin command '{normalized}' not found or failed"))
        } else {
            None
        };
        let _ = tx.send(ServerMessage::PluginCommandResult {
            session_id,
            request_id,
            output,
            error,
        });
    });
    None
}

pub(crate) async fn handle_list_plugin_panels(
    session_manager: &Arc<SessionManager>,
) -> ServerMessage {
    let panels = match session_manager.extension_dispatcher.get() {
        Some(dispatcher) => dispatcher
            .list_panels()
            .await
            .into_iter()
            .map(|p| mew_protocol::PluginPanelInfo {
                extension: p.extension,
                panel_id: p.panel_id,
                title: p.title,
                icon_svg: p.icon_svg,
                color: p.color,
            })
            .collect(),
        None => Vec::new(),
    };
    ServerMessage::PluginPanels { panels }
}

pub(crate) fn handle_read_plugin_panel(
    session_manager: &Arc<SessionManager>,
    client_tx: &ClientSender,
    connection_lifetime: &CancellationToken,
    extension: String,
    panel_id: String,
    request_id: String,
) -> Option<ServerMessage> {
    let Some(dispatcher) = session_manager.extension_dispatcher.get().cloned() else {
        return Some(ServerMessage::PluginPanelContent {
            extension,
            panel_id,
            request_id,
            html: None,
            error: Some("no extensions loaded".into()),
        });
    };
    let tx = client_tx.clone();
    let lifetime = connection_lifetime.clone();
    tokio::spawn(async move {
        let result = tokio::select! {
            res = dispatcher.read_panel_html(&extension, &panel_id) => res,
            _ = lifetime.cancelled() => return,
        };
        let (html, error) = match result {
            Ok(html) => (Some(html), None),
            Err(err) => (None, Some(err)),
        };
        let _ = tx.send(ServerMessage::PluginPanelContent {
            extension,
            panel_id,
            request_id,
            html,
            error,
        });
    });
    None
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_plugin_panel_action(
    session_manager: &Arc<SessionManager>,
    client_tx: &ClientSender,
    connection_lifetime: &CancellationToken,
    extension: String,
    panel_id: String,
    session_id: String,
    request_id: String,
    payload: serde_json::Value,
) -> Option<ServerMessage> {
    let Some(dispatcher) = session_manager.extension_dispatcher.get().cloned() else {
        return Some(ServerMessage::PluginPanelActionResult {
            extension,
            panel_id,
            request_id,
            result: None,
            error: Some("no extensions loaded".into()),
        });
    };
    let tx = client_tx.clone();
    let lifetime = connection_lifetime.clone();
    tokio::spawn(async move {
        let sid = (!session_id.is_empty()).then_some(session_id.as_str());
        let res = tokio::select! {
            res = dispatcher.execute_panel_action(&extension, &panel_id, sid, payload) => res,
            _ = lifetime.cancelled() => return,
        };
        let (result, error) = match res {
            Ok(val) => (Some(val), None),
            Err(err) => (None, Some(err)),
        };
        let _ = tx.send(ServerMessage::PluginPanelActionResult {
            extension,
            panel_id,
            request_id,
            result,
            error,
        });
    });
    None
}
