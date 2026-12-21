use chrono::Utc;
use tokio::sync::mpsc;

use mew_message::{
    AssistantMeta, ErrorKind, Finish, Message, MessageError, Part, PartId, Role, Time, Tokens,
};
use mew_provider::ProviderEvent;

use crate::agent::Agent;
use crate::AgentEvent;

impl Agent {
    pub(crate) async fn handle_provider_event(
        &self,
        ev: &ProviderEvent,
        assistant_msg: &mut Option<Message>,
        ev_tx: &mpsc::Sender<AgentEvent>,
    ) {
        match ev {
            ProviderEvent::PartStart { part } => {
                if assistant_msg.is_none() {
                    *assistant_msg = Some(self.start_assistant_message());
                }
                if let Some(ref mut msg) = assistant_msg {
                    msg.parts.push(part.clone());
                }
                let _ = ev_tx
                    .send(AgentEvent::Provider(ProviderEvent::PartStart {
                        part: part.clone(),
                    }))
                    .await;
            }
            ProviderEvent::PartDelta {
                part_id,
                field,
                delta,
            } => {
                if let Some(ref mut msg) = assistant_msg {
                    self.apply_delta(msg, *part_id, field, delta);
                }
                let _ = ev_tx
                    .send(AgentEvent::Provider(ProviderEvent::PartDelta {
                        part_id: *part_id,
                        field,
                        delta: delta.clone(),
                    }))
                    .await;
            }
            ProviderEvent::PartEnd { part_id } => {
                if let Some(ref mut msg) = assistant_msg {
                    self.reconcile_tool_call_input(msg, *part_id);
                }
                let _ = ev_tx
                    .send(AgentEvent::Provider(ProviderEvent::PartEnd {
                        part_id: *part_id,
                    }))
                    .await;
            }
            ProviderEvent::MessageEnd {
                finish,
                usage,
                cost,
            } => {
                if let Some(ref mut msg) = assistant_msg {
                    if *finish != Finish::ToolUse {
                        msg.parts.retain(|part| !matches!(part, Part::ToolCall(_)));
                    }
                    let now = Utc::now().timestamp_millis();
                    msg.time.completed = Some(now);
                    if let Some(ref mut meta) = msg.assistant {
                        meta.finish = Some(*finish);
                        meta.tokens = *usage;
                        meta.cost = *cost;
                        if *finish == Finish::Error {
                            meta.error = Some(MessageError {
                                kind: ErrorKind::ProviderApi,
                                message: "provider reported a failed response".into(),
                            });
                        }
                        // Backfill the manifest with real usage data and
                        // scale segment token counts, then drop nested history
                        // children so stored transcripts stay O(1) per turn.
                        if let Some(ref mut manifest) = meta.manifest {
                            crate::manifest::backfill_manifest(manifest, usage);
                            crate::manifest::compact_manifest(manifest);
                        }
                    }
                    self.append_message(msg.clone()).await;
                }
                let _ = ev_tx
                    .send(AgentEvent::Provider(ProviderEvent::MessageEnd {
                        finish: *finish,
                        usage: *usage,
                        cost: *cost,
                    }))
                    .await;
            }
            ProviderEvent::RetryWait {
                attempt,
                max_attempts,
                delay_secs,
                reason,
            } => {
                let _ = ev_tx
                    .send(AgentEvent::Provider(ProviderEvent::RetryWait {
                        attempt: *attempt,
                        max_attempts: *max_attempts,
                        delay_secs: *delay_secs,
                        reason: reason.clone(),
                    }))
                    .await;
            }
            ProviderEvent::Error(err) => {
                if let Some(ref mut msg) = assistant_msg {
                    msg.parts.retain(|part| !matches!(part, Part::ToolCall(_)));
                    let now = Utc::now().timestamp_millis();
                    msg.time.completed = Some(now);
                    if let Some(ref mut meta) = msg.assistant {
                        meta.error = Some(err.clone());
                        if let Some(ref mut manifest) = meta.manifest {
                            crate::manifest::compact_manifest(manifest);
                        }
                    }
                    self.append_message(msg.clone()).await;
                }
                let _ = ev_tx
                    .send(AgentEvent::Provider(ProviderEvent::Error(err.clone())))
                    .await;
                let _ = ev_tx.send(AgentEvent::Error(err.message.clone())).await;
            }
        }
    }

    pub fn apply_delta(&self, msg: &mut Message, part_id: PartId, field: &str, delta: &str) {
        for part in &mut msg.parts {
            if part.id() != part_id {
                continue;
            }
            match part {
                Part::Text(ref mut p) => {
                    if field == "text" || field.is_empty() {
                        p.text.push_str(delta);
                    }
                }
                Part::Reasoning(ref mut p) => {
                    if field == "text" || field.is_empty() {
                        p.text.push_str(delta);
                    } else if field == "signature" {
                        p.signature = Some(delta.to_string());
                    } else if field == "encrypted_content" {
                        p.encrypted_content = Some(delta.to_string());
                    }
                }
                Part::ToolCall(ref mut p) => match field {
                    "arguments" => p.raw_input.push_str(delta),
                    "call_id" => p.call_id.push_str(delta),
                    "tool_name" => p.tool_name.push_str(delta),
                    _ => {}
                },
                _ => {}
            }
        }
    }

    /// Materialize the streamed tool-call arguments into `state.input`.
    ///
    /// Both providers send `PartDelta { field: "arguments", ... }` deltas that
    /// the agent appends to `raw_input`. The provider-side accumulator parses
    /// them into a `Value`, but only on a local copy that is never re-emitted
    /// to the agent. Without this hook, `state.input` stays at `Value::Null`
    /// for the entire streaming window — and the JSONL session file, the
    /// downstream tool execution, and any consumer that reads `state.input()`
    /// (e.g. the subagent dispatcher) all see a null/empty input.
    pub fn reconcile_tool_call_input(&self, msg: &mut Message, part_id: PartId) {
        for part in &mut msg.parts {
            if part.id() != part_id {
                continue;
            }
            if let Part::ToolCall(ref mut p) = part {
                if p.raw_input.is_empty() {
                    return;
                }
                match serde_json::from_str(&p.raw_input) {
                    Ok(value) => {
                        p.state.set_input(value);
                        // Release the raw JSON copy once parsed into `state.input`.
                        p.raw_input.clear();
                        p.raw_input.shrink_to_fit();
                    }
                    Err(e) => tracing::warn!(
                        part_id = %part_id,
                        raw_input = %p.raw_input,
                        error = %e,
                        "failed to parse streamed tool arguments",
                    ),
                }
                return;
            }
        }
    }

    pub(crate) async fn append_message(&self, msg: Message) {
        let mut messages = self.messages.lock().await;
        messages.push(msg.clone());
        drop(messages);

        if let Some(session) = &self.session {
            let mut session = session.lock().await;
            if let Err(e) = session.write_message(&msg).await {
                tracing::error!("session write failed: {}", e);
            }
        }
    }

    pub(crate) fn start_assistant_message(&self) -> Message {
        // Consume the pending manifest captured at prompt assembly time.
        // If the turn errors before PartStart fires, the manifest stays
        // in the mutex and is overwritten at the top of the next turn.
        let manifest = self.pending_manifest.lock().unwrap().take();

        Message {
            id: ulid::Ulid::new(),
            session_id: self.session_id,
            role: Role::Assistant,
            parts: Vec::new(),
            time: Time {
                created: Utc::now().timestamp_millis(),
                completed: None,
            },
            assistant: Some(AssistantMeta {
                provider_id: String::new(),
                model_id: String::new(),
                cost: 0.0,
                tokens: Tokens::default(),
                finish: None,
                error: None,
                manifest,
                nested_tool_calls: Vec::new(),
            }),
        }
    }
}
