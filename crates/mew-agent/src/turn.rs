use chrono::Utc;
use futures::StreamExt;
use tokio::sync::mpsc;
use ulid::Ulid;

use mew_hooks::ChatParams;
use mew_message::{
    CompactionPart, ErrorKind, Finish, Message, MessageError, Part, PartBase, Role, TextPart, Time,
    ToolResultPart, ToolState, ToolStateError, ToolTime,
};
use mew_provider::{ProviderError, ProviderEvent, Request, ToolDef};
use mew_subagents::ChildGuidanceError;
use mew_tools::tools::flag_important::{FlagMode, FlaggedFile};

use crate::agent::{AcceptedPrompt, Agent, PromptAdmissionError, TurnInput};
use crate::{AgentEvent, GoalStatus};

const MAX_PRESERVED_FLAG_BYTES: usize = 1024 * 1024;

async fn read_flagged_file(
    path: &std::path::Path,
    limit: usize,
    deadline: tokio::time::Instant,
) -> Result<String, String> {
    use tokio::io::AsyncReadExt;
    let owned = path.to_path_buf();
    let read = async move {
        let file = tokio::task::spawn_blocking(move || {
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(nix::libc::O_NONBLOCK);
            }
            let file = options.open(owned)?;
            if !file.metadata()?.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "not a regular file",
                ));
            }
            Ok(file)
        })
        .await
        .map_err(std::io::Error::other)??;
        let mut bytes = Vec::new();
        tokio::fs::File::from_std(file)
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .await?;
        Ok::<_, std::io::Error>(bytes)
    };
    let bytes = tokio::time::timeout_at(deadline, read)
        .await
        .map_err(|_| format!("Timed out reading flagged file {}", path.display()))?
        .map_err(|error| format!("Could not read flagged file {}: {error}", path.display()))?;
    if bytes.len() > limit {
        return Err(format!(
            "flagged files are too large to preserve during compaction; reference {} instead",
            path.display()
        ));
    }
    String::from_utf8(bytes)
        .map_err(|error| format!("Flagged file {} is not UTF-8: {error}", path.display()))
}

impl Agent {
    pub(crate) fn build_prompt_message(
        &self,
        prompt: String,
        attachments: Vec<Part>,
    ) -> Result<Message, PromptAdmissionError> {
        if !self.supports_vision
            && attachments
                .iter()
                .any(|part| matches!(part, Part::File(file) if file.mime.starts_with("image/")))
        {
            return Err(PromptAdmissionError::UnsupportedImage);
        }

        let msg_id = Ulid::new();
        let mut parts = Vec::with_capacity(attachments.len() + 1);
        parts.push(Part::Text(TextPart {
            base: PartBase {
                id: Ulid::new(),
                message_id: msg_id,
                session_id: self.session_id,
            },
            text: prompt,
            synthetic: false,
        }));
        for mut attachment in attachments {
            if let Part::File(ref mut file) = attachment {
                file.base.message_id = msg_id;
                file.base.session_id = self.session_id;
            }
            parts.push(attachment);
        }

        Ok(Message {
            id: msg_id,
            session_id: self.session_id,
            role: Role::User,
            parts,
            time: Time {
                created: Utc::now().timestamp_millis(),
                completed: None,
            },
            assistant: None,
        })
    }

    pub(crate) async fn run_loop(
        &mut self,
        input: TurnInput,
        ev_tx: mpsc::Sender<AgentEvent>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match input {
            TurnInput::Accepted(AcceptedPrompt(message)) => {
                self.messages.lock().await.push(*message);
            }
            TurnInput::AcceptedEnriched(AcceptedPrompt(message), text, attachments) => {
                let mut model_message = *message;
                if let Some(Part::Text(text_part)) = model_message
                    .parts
                    .iter_mut()
                    .find(|part| matches!(part, Part::Text(_)))
                {
                    text_part.text = text;
                }
                model_message.parts.extend(attachments);
                self.messages.lock().await.push(model_message);
            }
            TurnInput::New { text, attachments } => {
                match self.build_prompt_message(text, attachments) {
                    Ok(message) => self.append_message(message).await,
                    Err(error) => {
                        let _ = ev_tx.send(AgentEvent::Error(error.to_string())).await;
                        return Ok(());
                    }
                }
            }
        }
        self.inject_orphaned_subagent_tasks().await;
        let result = self.turn_loop(ev_tx.clone()).await;
        self.provider.abandon_pending(self.session_id).await;
        drop(ev_tx);
        result
    }

    /// On the first turn of a resumed session, surface any subagent tasks the
    /// previous run left uncollected: one synthetic message listing them, with
    /// each result recovered from the child transcript where possible. The
    /// registry file is cleared after the message is appended so it surfaces
    /// exactly once.
    async fn inject_orphaned_subagent_tasks(&mut self) {
        let Some(path) = self.subagent_registry_path.clone() else {
            return;
        };
        {
            let mut handled = self.subagent_registry_handled.lock().await;
            if *handled {
                return;
            }
            // Mark handled *before* the async work so a re-entrant turn can't
            // double-inject. If load fails below, the records are lost for
            // this process lifetime — acceptable tradeoff for surface-once.
            *handled = true;
        }
        let records = match crate::subagent_registry::load(&path).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "failed to load subagent task registry");
                return;
            }
        };
        if records.is_empty() {
            return;
        }

        let session_dir = path.parent().map(|p| p.to_path_buf());
        let mut lines = String::new();
        for r in &records {
            let todo_note = match r.todo_id {
                Some(id) => format!(", todo #{}", id),
                None => String::new(),
            };
            let recovered = match (&session_dir, &r.child_session_id) {
                (Some(dir), Some(child_id)) => {
                    crate::subagent_registry::recover_child_text(dir, child_id).await
                }
                _ => None,
            };
            let outcome = match recovered {
                Some(text) => {
                    let trimmed: String = text.chars().take(2000).collect();
                    format!("recovered result:\n{}", trimmed)
                }
                None => "result lost (transcript unavailable)".to_string(),
            };
            lines.push_str(&format!(
                "- {} ({}{}): {}\n",
                r.task_id, r.name, todo_note, outcome
            ));
        }
        let msg = Message {
            id: Ulid::new(),
            session_id: self.session_id,
            role: Role::User,
            parts: vec![Part::Text(TextPart {
                base: PartBase {
                    id: Ulid::new(),
                    message_id: Ulid::new(),
                    session_id: self.session_id,
                },
                text: format!(
                    "<orphaned_subagent_tasks>\n\
                     The previous run of this session ended with {} subagent task(s) that \
                     were never collected:\n\
                     {lines}\
                     Use these results or disregard them as you see fit.\n\
                     </orphaned_subagent_tasks>",
                    records.len()
                ),
                synthetic: true,
            })],
            time: Time {
                created: Utc::now().timestamp_millis(),
                completed: None,
            },
            assistant: None,
        };
        self.append_message(msg).await;

        // Surface once: clear the registry only after the message is safely
        // appended, so a crash between here and the clear at worst re-surfaces
        // the orphans on the next resume instead of losing them.
        if let Err(e) = crate::subagent_registry::save(&path, &[]).await {
            tracing::warn!(error = %e, "failed to clear subagent task registry");
        }
    }

    pub(crate) async fn turn_loop(
        &mut self,
        ev_tx: mpsc::Sender<AgentEvent>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut turn_count: u32 = 0;
        let mut continuing_for_guidance = false;
        let mut continuing_for_user_guidance = false;
        let mut overflow_error_message: Option<String> = None;
        let mut force_overflow_compact = false;
        let mut overflow_compacted = false;
        loop {
            if self.cancel_token.is_cancelled() {
                let _ = ev_tx.send(AgentEvent::Error("aborted".into())).await;
                return Ok(());
            }
            if let Some(max) = self.max_turns {
                if turn_count >= max {
                    tracing::info!(turn_count, max, "max turns reached");
                    // Child runners report their turn limit after draining the
                    // final response and its tool results.
                    if self.child_guidance.is_none() {
                        let _ = ev_tx
                            .send(AgentEvent::Error(format!(
                                "max turns exceeded ({} turns)",
                                turn_count
                            )))
                            .await;
                    }
                    return Ok(());
                }
            }
            turn_count += 1;
            let (tool_defs, direct_tool_defs) = self.request_tool_defs();

            // Check if compaction is needed (forced, overflow retry, or auto).
            let force_flag = {
                let mut flag = self.force_compact.lock().await;
                let was = *flag;
                *flag = false;
                was
            };
            let overflow_retry = std::mem::take(&mut force_overflow_compact);
            let pending_overflow_error = overflow_error_message.take();
            let force = force_flag || overflow_retry;
            // A configured retention window may make a deferred refresh safe
            // without compaction. Unknown retention remains conservative.
            self.apply_deferred_system_rebuild_if_safe();
            let system = self.request_system().await;

            // Chat params / headers: give plugins a chance to modify them
            // before the request goes out. Defaults are "use the provider's
            // own defaults" — plugins can set specific values when they
            // know what works.
            //
            // If the reasoning truncator flagged the previous turn's
            // reasoning as over-length, force this request to call a
            // tool. This breaks the "But.. Wait.. Actually.." loop that
            // open models fall into without external pressure.
            let force_tool_choice = self.take_force_tool_choice();
            // Default `max_output_tokens` from the agent's configured
            // value. Saturation to i32 is safe — 32K is well within range
            // and i32::MAX is 2.1B, so the only thing saturation affects
            // is pathologically-large values (which is fine — those
            // saturate to "lots of output" intent).
            let default_max_tokens: Option<i32> = if self.default_max_output_tokens > 0 {
                Some(self.default_max_output_tokens.clamp(1, i32::MAX as i64) as i32)
            } else {
                None
            };
            let params = self
                .dispatcher
                .on_chat_params(ChatParams {
                    temperature: None,
                    top_p: None,
                    max_tokens: default_max_tokens,
                    tool_choice: if force_tool_choice {
                        Some(mew_hooks::ToolChoice::Required)
                    } else {
                        None
                    },
                })
                .await;
            let headers = self
                .dispatcher
                .on_chat_headers(http::HeaderMap::new())
                .await;

            let mut req = Request {
                session_id: Some(self.session_id),
                cancel_token: self.cancel_token.clone(),
                model: String::new(),
                messages: self.prepare_messages().await,
                tools: tool_defs,
                system,
                reasoning: self.reasoning.clone(),
                params: Some(mew_provider::ChatParams {
                    temperature: params.temperature,
                    top_p: params.top_p,
                    max_tokens: params.max_tokens,
                    tool_choice: params.tool_choice.map(|c| match c {
                        mew_hooks::ToolChoice::Auto => mew_provider::ToolChoice::Auto,
                        mew_hooks::ToolChoice::Required => mew_provider::ToolChoice::Required,
                        mew_hooks::ToolChoice::None_ => mew_provider::ToolChoice::None_,
                    }),
                }),
                headers,
                supports_vision: self.supports_vision,
            };

            if !self.pending_guidance.lock().await.is_empty() {
                match self.provider.can_accept_guidance(&req).await {
                    Ok(true) => {
                        self.drain_guidance().await;
                        req.messages = self.prepare_messages().await;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        let _ = ev_tx
                            .send(AgentEvent::Error(format!(
                                "Could not deliver queued guidance: {error}"
                            )))
                            .await;
                        return Ok(());
                    }
                }
            }

            if !force
                && self.is_prefix_mutation_safe()
                && crate::compaction::prune_stale_tool_outputs(&mut req.messages, self.keep_turns)
                    > 0
            {
                self.sync_pruned_tool_outputs(&req.messages).await;
            }

            let mut manifest = match self
                .fit_request_context_with_options(
                    &mut req,
                    force,
                    overflow_retry,
                    None,
                    Some(&ev_tx),
                )
                .await
            {
                Ok((manifest, removed, _)) => {
                    if overflow_retry && removed == 0 {
                        let message = pending_overflow_error.unwrap_or_else(|| {
                            "provider reported context overflow and nothing could be compacted"
                                .into()
                        });
                        let _ = ev_tx.send(AgentEvent::Error(message)).await;
                        return Ok(());
                    }
                    manifest
                }
                Err(message) => {
                    if continuing_for_guidance {
                        if let Some((admission, _)) =
                            self.child_guidance.as_ref().and_then(|queue| queue.claim())
                        {
                            admission.finish(Err(ChildGuidanceError::Rejected(message)));
                        }
                    } else {
                        let _ = ev_tx.send(AgentEvent::Error(message)).await;
                    }
                    return Ok(());
                }
            };
            let guided = self.admit_child_guidance(&mut req, &mut manifest).await;
            if continuing_for_guidance && !guided && !continuing_for_user_guidance {
                // The previous clean response already completed the original
                // task. A rejected guide needs no extra provider call.
                return Ok(());
            }
            if continuing_for_guidance || continuing_for_user_guidance {
                let _ = ev_tx.send(AgentEvent::ChildGuidanceContinuation).await;
                continuing_for_guidance = false;
                continuing_for_user_guidance = false;
            }
            render_compaction_summary(&mut req.messages);
            resolve_blob_attachments(&mut req.messages);
            match self.provider.replay_budget(&req).await {
                Ok(Some((size, limit))) if size > limit => {
                    let _ = ev_tx.send(AgentEvent::Error("The request exceeds its provider's replay limit. Shorten the latest message or attachments.".into())).await;
                    return Ok(());
                }
                Err(error) => {
                    let _ = ev_tx
                        .send(AgentEvent::Error(format!(
                            "Could not measure provider replay: {error}"
                        )))
                        .await;
                    return Ok(());
                }
                _ => {}
            }
            self.dispatcher
                .on_pre_model_turn(&req.messages, &req.system)
                .await;

            *self.pending_manifest.lock().unwrap() = Some(manifest);

            let cancel = self.cancel_token.clone();
            let opening = async {
                let fallback = self
                    .fallback_models
                    .as_ref()
                    .filter(|models| !models.is_empty())
                    .zip(self.provider_builder.as_ref())
                    .map(|(models, builder)| (models.clone(), builder.clone(), req.clone()));
                self.mark_prompt_request_sent();
                let primary_error = match self.provider.stream(req).await {
                    Ok(stream) => return Ok(stream),
                    Err(error) => error,
                };
                if matches!(
                    primary_error,
                    ProviderError::Classified {
                        kind: ErrorKind::ContextOverflow,
                        ..
                    }
                ) {
                    return Err((true, format!("provider stream: {primary_error}")));
                }
                let Some((models, builder, request)) = fallback else {
                    return Err((false, format!("provider stream: {primary_error}")));
                };

                let mut last_error = primary_error.to_string();
                for (index, model) in models.iter().enumerate() {
                    tracing::warn!(error = %last_error, fallback = %model, "trying fallback provider");
                    let _ = ev_tx
                        .send(AgentEvent::Provider(ProviderEvent::RetryWait {
                            attempt: index as u32 + 1,
                            max_attempts: models.len() as u32,
                            delay_secs: 0,
                            reason: format!("trying fallback: {model}"),
                        }))
                        .await;
                    let (provider_id, model_id) = model.split_once('/').unwrap_or((model, ""));
                    let mut fallback_request = request.clone();
                    let code_mode = self.uses_code_mode_for(provider_id, model_id);
                    fallback_request.system = self.request_system_for_mode(code_mode).await;
                    fallback_request.tools = if code_mode {
                        if self.python_available() {
                            vec![self.python_tool_definition()]
                        } else {
                            vec![]
                        }
                    } else {
                        direct_tool_defs.clone()
                    };
                    match (builder.0)(model) {
                        Ok(provider) => {
                            match provider.replay_budget(&fallback_request).await {
                                Ok(Some((size, limit))) if size > limit => {
                                    last_error = "The request exceeds its provider's replay limit. Shorten the latest message or attachments.".into();
                                    continue;
                                }
                                Err(error) => {
                                    last_error = error.to_string();
                                    continue;
                                }
                                _ => {}
                            }
                            match provider.stream(fallback_request).await {
                                Ok(stream) => {
                                    let previous = std::mem::replace(&mut self.provider, provider);
                                    previous.abandon_pending(self.session_id).await;
                                    self.set_model_info(model_id, provider_id);
                                    return Ok(stream);
                                }
                                Err(error) => last_error = error.to_string(),
                            }
                        }
                        Err(error) => last_error = error,
                    }
                }
                Err((
                    false,
                    format!("all fallback models exhausted: {last_error}"),
                ))
            };
            let mut stream = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    let _ = ev_tx.send(AgentEvent::Error("aborted".into())).await;
                    return Ok(());
                }
                result = opening => match result {
                    Ok(stream) => stream,
                    Err((true, error)) if !overflow_compacted => {
                        tracing::warn!("provider reported context overflow; compacting and retrying");
                        overflow_compacted = true;
                        force_overflow_compact = true;
                        overflow_error_message = Some(error);
                        turn_count = turn_count.saturating_sub(1);
                        continue;
                    }
                    Err((_, error)) => {
                        let _ = ev_tx.send(AgentEvent::Error(error)).await;
                        return Ok(());
                    }
                },
            };

            let mut assistant_msg: Option<Message> = None;

            let mut retry_overflow: Option<String> = None;
            let finish = loop {
                tokio::select! {
                    biased;
                    _ = self.cancel_token.cancelled() => {
                        if let Some(ref mut msg) = assistant_msg {
                            msg.parts.retain(|part| !matches!(part, Part::ToolCall(_)));
                            msg.time.completed = Some(Utc::now().timestamp_millis());
                            if let Some(meta) = &mut msg.assistant {
                                meta.error = Some(MessageError {
                                    kind: ErrorKind::Aborted,
                                    message: "aborted".into(),
                                });
                                if let Some(ref mut manifest) = meta.manifest {
                                    crate::manifest::compact_manifest(manifest);
                                }
                            }
                            self.append_message(msg.clone()).await;
                        }
                        let _ = ev_tx.send(AgentEvent::Error("aborted".into())).await;
                        return Ok(());
                    }
                    ev = stream.next() => {
                        match ev {
                            None => {
                                let error = ProviderEvent::Error(MessageError {
                                    kind: ErrorKind::ProviderApi,
                                    message: "provider stream ended before completion".into(),
                                });
                                self.handle_provider_event(&error, &mut assistant_msg, &ev_tx).await;
                                self.dispatcher.on_provider_event(&error).await;
                                return Ok(());
                            }
                            Some(mut ev) => {
                                if let ProviderEvent::Error(error) = &ev {
                                    if error.kind == ErrorKind::ContextOverflow
                                        && assistant_msg.is_none()
                                        && !overflow_compacted
                                    {
                                        retry_overflow = Some(error.message.clone());
                                        break Finish::Error;
                                    }
                                }
                                if let ProviderEvent::MessageEnd { usage, cost, .. } = &mut ev {
                                    if !cost.is_finite() || *cost <= 0.0 {
                                        let uncached_input = usage.input.saturating_sub(
                                            usage.cache_read.saturating_add(usage.cache_write),
                                        );
                                        *cost = (f64::from(uncached_input) * self.input_price
                                            + f64::from(usage.output) * self.output_price
                                            + f64::from(usage.reasoning) * self.reasoning_price
                                            + f64::from(usage.cache_read) * self.cache_read_price
                                            + f64::from(usage.cache_write) * self.cache_write_price)
                                            / 1_000_000.0;
                                    }
                                }
                                self.handle_provider_event(
                                    &ev,
                                    &mut assistant_msg,
                                    &ev_tx,
                                ).await;
                                // Specific typed hook for subprocess plugins.
                                self.dispatcher.on_provider_event(&ev).await;
                                // Dedicated telemetry hook for metrics/OTEL
                                // plugins that only care about the final
                                // response, not every stream delta.
                                if let ProviderEvent::MessageEnd {
                                    ref finish,
                                    ref usage,
                                    cost,
                                } = ev
                                {
                                    let finish_str = format!("{:?}", finish);
                                    self.dispatcher
                                        .on_model_finish(
                                            &finish_str,
                                            usage.input,
                                            usage.output,
                                            cost,
                                        )
                                        .await;
                                    break *finish;
                                }
                                if matches!(ev, ProviderEvent::Error(_)) {
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
            };

            if let Some(error) = retry_overflow {
                tracing::warn!(
                    "provider stream reported context overflow; compacting and retrying"
                );
                overflow_compacted = true;
                force_overflow_compact = true;
                overflow_error_message = Some(error);
                turn_count = turn_count.saturating_sub(1);
                continue;
            }
            overflow_compacted = false;

            if finish == Finish::Error {
                let _ = ev_tx
                    .send(AgentEvent::Error(
                        "provider reported a failed response".into(),
                    ))
                    .await;
                return Ok(());
            }
            if assistant_msg.is_none() {
                let _ = ev_tx
                    .send(AgentEvent::Error("no assistant message received".into()))
                    .await;
                return Ok(());
            }

            // Reasoning-truncation hook: if any reasoning trace in this
            // turn exceeded the configured threshold, truncate the part
            // in place, append a short acknowledgement Text part to the
            // SAME assistant message, and flag the next request to force
            // a tool call. The ack is appended as a part (not a new
            // message) so the wire builder keeps pairing the assistant's
            // tool_calls with the user message's ToolResultParts that
            // follow — a forged assistant message between them would
            // break the alternation and cause providers to reject the
            // request ("insufficient tool messages following toolcalls").
            if self.reasoning_truncation_enabled {
                if let Some(msg) = assistant_msg.as_mut() {
                    if self.maybe_truncate_reasoning_in_place(msg) {
                        let ack_text_part = Part::Text(TextPart {
                            base: PartBase {
                                id: Ulid::new(),
                                message_id: msg.id,
                                session_id: self.session_id,
                            },
                            text: crate::reasoning_truncator::TRUNCATION_ACK_TEXT.to_string(),
                            synthetic: true,
                        });
                        msg.parts.push(ack_text_part);
                        tracing::info!(
                            threshold = self.reasoning_truncator.threshold,
                            "reasoning truncated; appended acknowledgement part + forcing tool_choice"
                        );
                        // Sync the modified assistant message back into
                        // the store so the next request sees the new part.
                        let updated_msg = msg.clone();
                        let mut messages = self.messages.lock().await;
                        for m in messages.iter_mut() {
                            if m.id == updated_msg.id {
                                *m = updated_msg;
                                break;
                            }
                        }
                        drop(messages);
                        self.reasoning_truncator.mark_truncated();
                    }
                }
            }

            let msg = assistant_msg.as_ref().ok_or_else(|| {
                Box::<dyn std::error::Error + Send + Sync>::from(
                    "assistant message missing after stream ended".to_string(),
                )
            })?;
            let pending = if finish == Finish::ToolUse {
                self.pending_tool_calls(msg)
            } else {
                Vec::new()
            };
            if pending.is_empty() {
                if self.cancel_token.is_cancelled() {
                    let _ = ev_tx.send(AgentEvent::Error("aborted".into())).await;
                    return Ok(());
                }
                let messages = {
                    let messages = self.messages.lock().await;
                    clone_messages_without_manifests(&messages)
                };
                self.dispatcher.on_turn_end(&messages).await;

                // Goal continuation: if there's an active goal, inject a
                // continuation prompt as a user message and loop back
                // instead of ending the turn.
                let should_continue = {
                    let mut goal_guard = self.goal.lock().await;
                    if let Some(ref mut goal) = *goal_guard {
                        if goal.status == GoalStatus::Active {
                            let max = std::env::var("MEW_GOAL_MAX_CONTINUATIONS")
                                .ok()
                                .and_then(|v| v.parse::<u32>().ok())
                                .unwrap_or(500);
                            if goal.continuation_count >= max {
                                let _ = ev_tx
                                    .send(AgentEvent::Error(format!(
                                        "goal auto-continuation stopped after {max} continuations"
                                    )))
                                    .await;
                                goal.status = GoalStatus::Paused;
                                false
                            } else {
                                goal.continuation_count += 1;
                                let count = goal.continuation_count;
                                let objective = goal.objective.clone();
                                let continuation_msg = Message {
                                    id: Ulid::new(),
                                    session_id: self.session_id,
                                    role: Role::User,
                                    parts: vec![Part::Text(TextPart {
                                        base: PartBase {
                                            id: Ulid::new(),
                                            message_id: Ulid::new(),
                                            session_id: self.session_id,
                                        },
                                        text: format!(
                                            "{GOAL_CONTINUATION_TAG} count=\"{count}\">\n\
                                             Continue working toward the objective below. \
                                             Avoid repeating work that is already done. \
                                             Choose the next concrete action.\n\n\
                                             Objective: {objective}\n\
                                             </goal_continuation>"
                                        ),
                                        synthetic: true,
                                    })],
                                    time: Time {
                                        created: Utc::now().timestamp_millis(),
                                        completed: None,
                                    },
                                    assistant: None,
                                };
                                self.append_message(continuation_msg).await;
                                true
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if should_continue {
                    // Reset the per-turn counter so the max_turns guard
                    // applies to each continuation independently, not to
                    // the entire goal session. The goal continuation
                    // count is tracked separately on GoalState.
                    turn_count = 0;
                    continue;
                }

                // Leak reminder: the model is about to end its turn with
                // subagent tasks it never collected. Nudge it to collect or
                // explicitly abandon them, capped per user turn so a model
                // that keeps spawning instead of collecting can't loop.
                if self.leak_reminder && self.leak_reminder_count < self.leak_reminder_max {
                    let outstanding = self.list_subagents().await;
                    if !outstanding.is_empty() {
                        self.leak_reminder_count += 1;
                        let mut lines = String::new();
                        for (name, task_id, elapsed_ms, todo_id) in &outstanding {
                            let todo_note = match todo_id {
                                Some(id) => format!(", todo #{}", id),
                                None => String::new(),
                            };
                            lines.push_str(&format!(
                                "- {} ({}, {}s elapsed{})\n",
                                task_id,
                                name,
                                elapsed_ms / 1000,
                                todo_note
                            ));
                        }
                        let reminder_msg = Message {
                            id: Ulid::new(),
                            session_id: self.session_id,
                            role: Role::User,
                            parts: vec![Part::Text(TextPart {
                                base: PartBase {
                                    id: Ulid::new(),
                                    message_id: Ulid::new(),
                                    session_id: self.session_id,
                                },
                                text: format!(
                                    "<subagent_task_reminder>\n\
                                     You started subagent tasks that have not been collected:\n\
                                     {lines}\n\
                                     Collect their results with subagent_wait (pass task_ids, \
                                     or all: true). Note: uncollected tasks keep occupying a \
                                     concurrency slot, and the agent cannot discard them on its \
                                     own.\n\
                                     </subagent_task_reminder>"
                                ),
                                synthetic: true,
                            })],
                            time: Time {
                                created: Utc::now().timestamp_millis(),
                                completed: None,
                            },
                            assistant: None,
                        };
                        self.append_message(reminder_msg).await;
                        turn_count = 0;
                        continue;
                    }
                }
                let user_guidance_waiting = !self.pending_guidance.lock().await.is_empty();
                if finish == Finish::Stop
                    && user_guidance_waiting
                    && self.max_turns.is_some_and(|max| turn_count >= max)
                {
                    let _ = ev_tx.send(AgentEvent::Error(
                        "Queued guidance was not delivered because the turn limit was reached; it remains queued for the next turn.".into()
                    )).await;
                }
                if finish == Finish::Stop
                    && self.max_turns.is_none_or(|max| turn_count < max)
                    && (user_guidance_waiting
                        || self
                            .child_guidance
                            .as_ref()
                            .is_some_and(|queue| queue.has_waiting_guide()))
                {
                    continuing_for_guidance = self
                        .child_guidance
                        .as_ref()
                        .is_some_and(|queue| queue.has_waiting_guide());
                    continuing_for_user_guidance = user_guidance_waiting;
                    continue;
                }

                return Ok(());
            }

            let mut result_parts = self
                .execute_pending_tool_calls(&pending, &mut assistant_msg, &ev_tx)
                .await;

            // If the turn was cancelled during tool execution, stop now
            // instead of looping back for another provider call. Make sure the
            // history we leave behind is still valid for the provider: an
            // assistant message with tool_calls must be followed by a tool
            // message for every call_id, so mark any unprocessed tool calls as
            // errored and append a matching result message.
            if self.cancel_token.is_cancelled() {
                if let Some(ref mut msg) = assistant_msg {
                    let now = Utc::now().timestamp_millis();
                    msg.time.completed = Some(now);
                    if let Some(meta) = &mut msg.assistant {
                        meta.error = Some(MessageError {
                            kind: ErrorKind::Aborted,
                            message: "aborted".into(),
                        });
                    }
                    let assistant_id = msg.id;
                    for tc in &pending {
                        let already_has_result = result_parts.iter().any(
                            |p| matches!(p, Part::ToolResult(ref tr) if tr.call_id == tc.call_id),
                        );
                        if !already_has_result {
                            self.update_tool_call(
                                msg,
                                tc.base.id,
                                ToolState::Error(ToolStateError {
                                    input: tc.state.input().clone(),
                                    error: "aborted".into(),
                                    time: ToolTime {
                                        start: now,
                                        end: Some(now),
                                    },
                                }),
                            );
                            result_parts.push(Part::ToolResult(ToolResultPart {
                                base: PartBase {
                                    id: Ulid::new(),
                                    message_id: assistant_id,
                                    session_id: self.session_id,
                                },
                                call_id: tc.call_id.clone(),
                            }));
                        }
                    }
                    // The assistant message was already appended at MessageEnd.
                    // Sync the updated state (aborted meta + terminal tool states)
                    // back into self.messages, then append the result message.
                    self.update_assistant_message(msg).await;
                    let result_msg = Message {
                        id: Ulid::new(),
                        session_id: self.session_id,
                        role: Role::User,
                        parts: result_parts,
                        time: Time {
                            created: now,
                            completed: None,
                        },
                        assistant: None,
                    };
                    self.append_message(result_msg).await;
                }
                let _ = ev_tx.send(AgentEvent::Error("aborted".into())).await;
                return Ok(());
            }

            // Sync updated assistant message (with tool state transitions)
            // back into self.messages so the next request has the correct state.
            if let Some(ref msg) = assistant_msg {
                tracing::debug!(msg_id = %msg.id, "syncing assistant message to store");
                self.update_assistant_message(msg).await;
            }

            let result_msg = Message {
                id: Ulid::new(),
                session_id: self.session_id,
                role: Role::User,
                parts: result_parts,
                time: Time {
                    created: Utc::now().timestamp_millis(),
                    completed: None,
                },
                assistant: None,
            };
            self.append_message(result_msg).await;

            let messages = {
                let messages = self.messages.lock().await;
                clone_messages_without_manifests(&messages)
            };
            let dispatcher = self.dispatcher.clone();
            tokio::spawn(async move {
                dispatcher.on_turn_end(&messages).await;
            });
            if std::mem::take(&mut *self.python_exit.lock().await)
                || assistant_msg.as_ref().is_some_and(|message| {
                    message.parts.iter().any(|part| {
                        matches!(part, Part::ToolCall(call) if call.tool_name == "exit_tool"
                        && matches!(call.state, ToolState::Completed(_)))
                    })
                })
            {
                return Ok(());
            }
        }
    }

    /// Record terminal tool state as a revision of the assistant message.
    async fn update_assistant_message(&self, message: &Message) {
        {
            let mut messages = self.messages.lock().await;
            if let Some(existing) = messages
                .iter_mut()
                .find(|existing| existing.id == message.id)
            {
                *existing = message.clone();
            }
        }
        if let Some(session) = &self.session {
            // The initial MessageEnd append already persisted the manifest.
            // Omit it from the revision line so tool-using turns do not write
            // it twice; readers preserve the earlier manifest for the same ID.
            let revision = clone_without_manifest(message);
            if let Err(error) = session.lock().await.write_message(&revision).await {
                tracing::error!(%error, "session write failed");
            }
        }
    }

    async fn admit_child_guidance(
        &self,
        request: &mut Request,
        manifest: &mut mew_message::TurnManifest,
    ) -> bool {
        use crate::child_guidance::CHILD_ENDED;

        let Some(guidance) = &self.child_guidance else {
            return false;
        };
        let Some((admission, text)) = guidance.claim() else {
            return false;
        };
        if self.cancel_token.is_cancelled() {
            admission.finish(Err(ChildGuidanceError::Rejected(CHILD_ENDED.into())));
            return false;
        }
        match self.provider.can_accept_guidance(request).await {
            Ok(true) => {}
            Ok(false) => {
                admission.finish(Err(ChildGuidanceError::Rejected(
                    "The provider cannot accept guidance while a tool is running; retry after the tool completes.".into(),
                )));
                return false;
            }
            Err(error) => {
                admission.finish(Err(ChildGuidanceError::Rejected(format!(
                    "Could not check whether child guidance can be delivered: {error}"
                ))));
                return false;
            }
        }
        let message = match self.build_prompt_message(text, vec![]) {
            Ok(message) => message,
            Err(error) => {
                admission.finish(Err(ChildGuidanceError::Rejected(error.to_string())));
                return false;
            }
        };
        request
            .messages
            .push(self.dispatcher.on_chat_message(message.clone()).await);
        let guided_manifest = self.request_manifest(request);
        let replay_budget = self.provider.replay_budget(request).await;
        let result = if self.cancel_token.is_cancelled() || guidance.is_closed() {
            Err(ChildGuidanceError::Rejected(CHILD_ENDED.into()))
        } else if let Err(error) = &replay_budget {
            Err(ChildGuidanceError::Rejected(format!(
                "Could not measure child guidance replay: {error}"
            )))
        } else if replay_budget
            .as_ref()
            .ok()
            .and_then(|budget| *budget)
            .is_some_and(|(bytes, limit)| bytes > limit)
        {
            Err(ChildGuidanceError::Rejected(
                "Child guidance would exceed its provider's replay limit.".into(),
            ))
        } else if self.context_window > 0
            && estimated_request_tokens(request, &guided_manifest) > self.context_window
        {
            Err(ChildGuidanceError::Rejected(
                "Child guidance would exceed its model's context window.".into(),
            ))
        } else {
            self.persist_prompt(&message, &admission.request_id)
                .await
                .map_err(|error| match error {
                    PromptAdmissionError::Persistence(
                        mew_session::SessionError::TranscriptCommitUnknown { .. },
                    ) => ChildGuidanceError::Unknown(format!(
                        "Could not confirm whether the child guidance was saved: {error}"
                    )),
                    _ => ChildGuidanceError::Rejected(format!(
                        "Could not save child guidance: {error}"
                    )),
                })
        };
        let accepted = result.is_ok();
        if accepted {
            self.messages.lock().await.push(message);
            *manifest = guided_manifest;
        } else if let Some(rejected) = request.messages.pop() {
            self.token_count_cache.lock().unwrap().remove(&rejected.id);
        }
        admission.finish(result);
        accepted
    }

    async fn request_system(&self) -> String {
        self.request_system_for_mode(self.uses_code_mode()).await
    }

    async fn request_system_for_mode(&self, code_mode: bool) -> String {
        let mut system = match &self.persona_prompt {
            Some(persona) => format!("{}\n\n{}", persona, self.system),
            None => self.system.clone(),
        };
        if code_mode && self.python_available() {
            system.push_str("\n\n## Python tool mode\n\nThe only direct tool is `python`. Call other available tools inside Python using `tools.name(arguments)`, with the schemas in the Python tool description. For example, use `result = tools.read({\"path\": \"file.txt\"}); text(result[\"output\"])` to read a file. Tool calls return dictionaries with `output` and `error`; check errors before using results. Python variables persist between calls. Use `text(value)` or `print` to show results. When Python is isolated, access the workspace and network through the available tools, not Python's direct file or network APIs.");
            if self.python_isolated() {
                system.push_str(" Python runs isolated in this session.");
            }
            system.push_str(&format!(
                " After {} minutes of inactivity, or when the idle worker limit requires eviction, Python may stop and its variables and scratch files are lost. If the daemon remains running, the next Python call reports this before running.",
                crate::python::PYTHON_IDLE_TIMEOUT.as_secs() / 60
            ));
        }
        self.dispatcher.on_system_prompt(system).await
    }

    async fn prepare_messages(&self) -> Vec<Message> {
        let mut messages = self.messages.lock().await.clone();
        for message in &mut messages {
            *message = self.dispatcher.on_chat_message(message.clone()).await;
        }
        strip_empty_text_parts(&mut messages);
        messages
    }

    async fn sync_pruned_tool_outputs(&self, pruned_messages: &[Message]) {
        let mut stored = self.messages.lock().await;
        for pruned_msg in pruned_messages {
            let Some(target_msg) = stored.iter_mut().find(|m| m.id == pruned_msg.id) else {
                continue;
            };
            for pruned_part in &pruned_msg.parts {
                let Part::ToolCall(pruned_tc) = pruned_part else {
                    continue;
                };
                let ToolState::Completed(pruned_completed) = &pruned_tc.state else {
                    continue;
                };
                if !crate::compaction::is_pruned_tool_output(&pruned_completed.output) {
                    continue;
                }
                for target_part in &mut target_msg.parts {
                    if let Part::ToolCall(target_tc) = target_part {
                        if target_tc.call_id == pruned_tc.call_id {
                            if let ToolState::Completed(target_completed) = &mut target_tc.state {
                                target_completed.output = pruned_completed.output.clone();
                            }
                        }
                    }
                }
            }
        }
    }

    fn request_tool_defs(&self) -> (Vec<ToolDef>, Vec<ToolDef>) {
        let mut tool_defs: Vec<ToolDef> = self
            .tools
            .values()
            .filter(|t| self.tool_available(t.name()))
            .map(|t| ToolDef {
                name: t.name().to_string(),
                description: t.description().to_string(),
                schema: t.schema().clone(),
            })
            .collect();
        sort_tool_defs(&mut tool_defs);
        let direct_tool_defs = tool_defs.clone();
        if self.uses_code_mode() && self.python_available() {
            // Without python, code mode has no tool to offer. Keeping the direct
            // definitions leaves the contract's terminal tool reachable instead
            // of stranding the model with none.
            tool_defs = vec![self.python_tool_definition()];
        }
        (tool_defs, direct_tool_defs)
    }

    async fn fit_request_context_with_instructions(
        &mut self,
        request: &mut Request,
        force: bool,
        focus: Option<&str>,
    ) -> Result<(mew_message::TurnManifest, usize, Option<String>), String> {
        self.fit_request_context_with_options(request, force, false, focus, None)
            .await
    }

    async fn fit_request_context_with_options(
        &mut self,
        request: &mut Request,
        force: bool,
        aggressive_tail: bool,
        focus: Option<&str>,
        events: Option<&mpsc::Sender<AgentEvent>>,
    ) -> Result<(mew_message::TurnManifest, usize, Option<String>), String> {
        let mut manifest = self.request_manifest(request);
        let mut estimated = estimated_request_tokens(request, &manifest);
        let threshold = ((self.context_window as f64 * self.compaction_threshold) as u32)
            .min(self.context_window);
        let over_budget = |estimated| self.context_window > 0 && estimated > self.context_window;
        let mut replay = self
            .provider
            .replay_budget(request)
            .await
            .map_err(|error| format!("Could not measure provider replay: {error}"))?;
        let mut replay_over = replay.is_some_and(|(size, limit)| size > limit);
        let mut replay_near = replay.is_some_and(|(size, limit)| size > limit - limit / 10);
        if !force && !replay_near && (self.context_window == 0 || estimated <= threshold) {
            return Ok((manifest, 0, None));
        }

        if !force
            && crate::compaction::prune_stale_tool_outputs(&mut request.messages, self.keep_turns)
                > 0
        {
            manifest = self.request_manifest(request);
            estimated = estimated_request_tokens(request, &manifest);
            replay = self
                .provider
                .replay_budget(request)
                .await
                .map_err(|error| format!("Could not measure provider replay: {error}"))?;
            replay_over = replay.is_some_and(|(size, limit)| size > limit);
            replay_near = replay.is_some_and(|(size, limit)| size > limit - limit / 10);
            if !replay_near
                && !over_budget(estimated)
                && (self.context_window == 0 || estimated <= threshold)
            {
                self.sync_pruned_tool_outputs(&request.messages).await;
                tracing::info!(
                    estimated,
                    threshold,
                    "pruned stale tool outputs below compaction threshold"
                );
                return Ok((manifest, 0, None));
            }
        }

        let before = &request.messages;
        let mut start = compaction_start(before, self.keep_turns);
        let mut fallback_start = compaction_start(before, 1);
        let latest_user = before.iter().rposition(|message| {
            message.role == Role::User
                && message.parts.iter().any(|part| match part {
                    Part::Text(text) => !text.synthetic && !text.text.trim().is_empty(),
                    Part::File(_) => true,
                    _ => false,
                })
        });
        if let Some(index) = latest_user.filter(|&index| {
            before[index]
                .parts
                .iter()
                .any(|part| matches!(part, Part::File(_)))
        }) {
            start = start.min(index);
            fallback_start = fallback_start.min(index);
        }
        if self
            .goal
            .lock()
            .await
            .as_ref()
            .is_some_and(|goal| goal.status == GoalStatus::Active)
        {
            if let Some(index) = before.iter().rposition(|message| {
                message.role == Role::User && message.parts.iter().any(|part| {
                    matches!(part, Part::Text(text) if text.synthetic && text.text.starts_with(GOAL_CONTINUATION_TAG))
                })
            }) {
                start = start.min(index);
                fallback_start = fallback_start.min(index);
            }
        }
        // Retain the configured tail when possible. If the request is already
        // above its replay limit or context window, or this is an overflow
        // retry, fall back to the smallest valid tail when ordinary compaction
        // cannot make enough room.
        let shrink_tail = replay_over || over_budget(estimated) || aggressive_tail;
        if (aggressive_tail || start == 0) && shrink_tail {
            start = fallback_start.max(start);
        }
        let dropped = before[..start]
            .iter()
            .filter(|message| !is_compaction_message(message))
            .count();
        if start == 0 || (dropped == 0 && (!force || aggressive_tail)) {
            return if replay_over {
                Err("The request exceeds its provider's replay limit. Shorten the latest message or attachments.".into())
            } else if over_budget(estimated) {
                Err(context_window_error(self.context_window))
            } else {
                Ok((manifest, 0, None))
            };
        }

        if let Some(tx) = events {
            let _ = tx
                .send(AgentEvent::Compacting {
                    active: true,
                    removed: None,
                    summary: None,
                })
                .await;
        }
        let result = self
            .finish_fit_compaction(
                request,
                force,
                estimated,
                &manifest,
                replay,
                replay_over,
                start,
                fallback_start,
                latest_user,
                focus,
            )
            .await;
        if let Some(tx) = events {
            let _ = tx
                .send(AgentEvent::Compacting {
                    active: false,
                    removed: result.as_ref().ok().map(|&(_, d, _)| d),
                    summary: result.as_ref().ok().and_then(|(_, _, s)| s.clone()),
                })
                .await;
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_fit_compaction(
        &mut self,
        request: &mut Request,
        force: bool,
        estimated: u32,
        manifest: &mew_message::TurnManifest,
        replay: Option<(usize, usize)>,
        replay_over: bool,
        mut start: usize,
        fallback_start: usize,
        latest_user: Option<usize>,
        focus: Option<&str>,
    ) -> Result<(mew_message::TurnManifest, usize, Option<String>), String> {
        let over_budget = |estimated| self.context_window > 0 && estimated > self.context_window;
        let state_path = self.flagged_files_path().await;
        let shared_flags = self.flagged_files.clone();
        let flags = shared_flags.lock().await.clone();
        let (previous, mut candidate, compacted_estimate, compacted_replay, dropped, summary) = loop {
            let before = &request.messages;
            let dropped = before[..start]
                .iter()
                .filter(|message| !is_compaction_message(message))
                .count();
            let summary = self
                .generate_compaction_summary(&before[..start], latest_user, focus)
                .await;
            let compacted = self
                .compacted_messages(&before[start..], force, dropped, summary.clone(), &flags)
                .await?;
            let previous = std::mem::replace(&mut request.messages, compacted);
            let candidate = self.request_manifest(request);
            let compacted_estimate = estimated_request_tokens(request, &candidate);
            let compacted_replay = match self.provider.replay_budget(request).await {
                Ok(value) => value,
                Err(error) => {
                    request.messages = previous;
                    return Err(format!("Could not measure provider replay: {error}"));
                }
            };
            let needs_smaller_tail = (replay_over
                && compacted_replay.is_some_and(|(size, limit)| size > limit))
                || (over_budget(estimated) && over_budget(compacted_estimate));
            if needs_smaller_tail && fallback_start > start {
                request.messages = previous;
                start = fallback_start;
                continue;
            }
            break (
                previous,
                candidate,
                compacted_estimate,
                compacted_replay,
                dropped,
                summary,
            );
        };
        let compacted_replay_over = compacted_replay.is_some_and(|(size, limit)| size > limit);
        let replay_improved = matches!(
            (replay, compacted_replay),
            (Some((before, before_limit)), Some((after, after_limit)))
                if before_limit > 0
                    && after_limit > 0
                    && (after as u128) * (before_limit as u128)
                        < (before as u128) * (after_limit as u128)
        );
        if compacted_replay_over
            || over_budget(compacted_estimate)
            || (!force && compacted_estimate >= estimated && !replay_improved)
        {
            request.messages = previous;
            return if replay_over || compacted_replay_over {
                Err("The request exceeds its provider's replay limit after compaction. Shorten the latest message or attachments.".into())
            } else if over_budget(estimated) {
                Err(context_window_error(self.context_window))
            } else {
                Ok((manifest.clone(), 0, None))
            };
        }

        let system = self.system.clone();
        self.apply_deferred_system_rebuild_after_compaction();
        if self.system != system {
            request.system = self.request_system().await;
            candidate = self.request_manifest(request);
            if self.context_window > 0
                && estimated_request_tokens(request, &candidate) > self.context_window
            {
                return Err(context_window_error(self.context_window));
            }
            if self
                .provider
                .replay_budget(request)
                .await
                .map_err(|error| format!("Could not measure provider replay: {error}"))?
                .is_some_and(|(size, limit)| size > limit)
            {
                return Err(
                    "The request exceeds its provider's replay limit after compaction.".into(),
                );
            }
        }

        self.dispatcher.on_pre_compaction(&previous).await;
        let current_flags = shared_flags.lock().await;
        if *current_flags != flags {
            return Err("Flagged files changed during compaction; please retry.".into());
        }
        self.commit_compaction(&request.messages, &current_flags, state_path.as_deref())
            .await?;
        drop(current_flags);
        self.dispatcher.on_post_compaction(&request.messages).await;
        tracing::info!(dropped, estimated, "compacted older context");
        Ok((candidate, dropped, Some(summary)))
    }

    async fn generate_compaction_summary(
        &self,
        dropped: &[Message],
        latest_user: Option<usize>,
        focus: Option<&str>,
    ) -> String {
        let trail = crate::compaction::extract_artifact_trail(dropped);
        let artifacts = trail.format_blocks();
        let narrative = if self.compaction_summarize_with_llm {
            let previous = crate::compaction::extract_previous_summary(dropped);
            let opening = crate::compaction::extract_opening_task(dropped);
            let req = crate::compaction::build_summarization_request(
                dropped,
                previous.as_deref(),
                opening.as_deref(),
                focus,
                &self.model_id,
            );
            self.summarize_with_provider(req).await
        } else {
            None
        }
        .unwrap_or_else(|| self.compaction_summary(dropped, latest_user));

        if artifacts.is_empty() {
            narrative
        } else if narrative.trim().is_empty() {
            artifacts
        } else {
            format!("{}\n\n{artifacts}", narrative.trim_end())
        }
    }

    async fn summarize_with_provider(&self, req: Request) -> Option<String> {
        let stream = match tokio::time::timeout(
            std::time::Duration::from_secs(45),
            self.provider.stream_auxiliary(req),
        )
        .await
        {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "compaction summarization failed; using fallback");
                return None;
            }
            Err(_) => {
                tracing::warn!("compaction summarization timed out; using fallback");
                return None;
            }
        };

        let collect = async move {
            let mut stream = stream;
            let mut active_text_part: Option<mew_message::PartId> = None;
            let mut text = String::new();
            while let Some(event) = futures::StreamExt::next(&mut stream).await {
                match event {
                    ProviderEvent::PartStart {
                        part: Part::Text(part),
                    } => {
                        active_text_part = Some(part.base.id);
                        text.push_str(&part.text);
                    }
                    ProviderEvent::PartDelta {
                        part_id,
                        field: "text",
                        delta,
                    } if active_text_part == Some(part_id) => {
                        text.push_str(&delta);
                    }
                    ProviderEvent::PartEnd { part_id } if active_text_part == Some(part_id) => {
                        active_text_part = None;
                    }
                    ProviderEvent::Error(error) => {
                        tracing::warn!(
                            error = %error.message,
                            "compaction stream error; using fallback"
                        );
                        return None;
                    }
                    _ => {}
                }
            }
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };

        match tokio::time::timeout(std::time::Duration::from_secs(45), collect).await {
            Ok(summary) => summary,
            Err(_) => {
                tracing::warn!("compaction summary stream timed out; using fallback");
                None
            }
        }
    }

    fn request_manifest(&self, request: &Request) -> mew_message::TurnManifest {
        crate::manifest::build_manifest(
            request,
            &self.model_id,
            self.context_window,
            &self.token_count_cache,
        )
    }

    async fn compacted_messages(
        &self,
        tail: &[Message],
        force: bool,
        removed: usize,
        summary: String,
        flagged: &[FlaggedFile],
    ) -> Result<Vec<Message>, String> {
        let tail_start_id = tail
            .iter()
            .find(|message| !is_compaction_message(message))
            .map(|message| message.id);
        let compact_id = Ulid::new();
        let compact_msg = Message {
            id: compact_id,
            session_id: self.session_id,
            role: Role::System,
            parts: vec![Part::Compaction(CompactionPart {
                base: PartBase {
                    id: Ulid::new(),
                    message_id: compact_id,
                    session_id: self.session_id,
                },
                auto: !force,
                overflow: false,
                tail_start_id,
                summary: Some(summary),
                removed_count: Some(removed as u32),
                preserved_context: Vec::new(),
            })],
            time: Time {
                created: Utc::now().timestamp_millis(),
                completed: None,
            },
            assistant: None,
        };
        let mut messages = vec![compact_msg];
        messages.extend(
            tail.iter()
                .filter(|message| !is_compaction_message(message))
                .cloned(),
        );

        // Re-inject flagged files so they survive compaction.
        if !flagged.is_empty() {
            let now = Utc::now().timestamp_millis();
            let mut preserved_bytes = 0usize;
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            for f in flagged.iter().rev() {
                let note_text = match f.mode {
                    FlagMode::Included => {
                        let remaining = MAX_PRESERVED_FLAG_BYTES.saturating_sub(preserved_bytes);
                        let content = read_flagged_file(&f.path, remaining, deadline)
                            .await
                            .map_err(|error| {
                                format!(
                                "{error}; restore the file or remove it from Pinned context (in the TUI, use /unflag {}) before retrying",
                                    f.path.display()
                                )
                            })?;
                        format!(
                            "Flagged file (preserved across compaction) — {}:\n\n{}",
                            f.path.display(),
                            content
                        )
                    }
                    FlagMode::Referenced => format!(
                        "Flagged file (referenced — re-read with the read tool when needed): {}",
                        f.path.display(),
                    ),
                };
                preserved_bytes = preserved_bytes.saturating_add(note_text.len());
                if preserved_bytes > MAX_PRESERVED_FLAG_BYTES {
                    return Err("flagged files are too large to preserve during compaction; use referenced mode".into());
                }
                let id = Ulid::new();
                messages.insert(
                    0,
                    Message {
                        id,
                        session_id: self.session_id,
                        role: Role::User,
                        parts: vec![Part::Text(TextPart {
                            base: PartBase {
                                id: Ulid::new(),
                                message_id: id,
                                session_id: self.session_id,
                            },
                            text: note_text,
                            synthetic: true,
                        })],
                        time: Time {
                            created: now,
                            completed: None,
                        },
                        assistant: None,
                    },
                );
            }
        }
        let marker_index = messages
            .iter()
            .position(is_compaction_message)
            .expect("compaction marker exists");
        let preserved = messages[..marker_index].to_vec();
        if let Part::Compaction(marker) = &mut messages[marker_index].parts[0] {
            marker.preserved_context = preserved;
        }
        Ok(messages)
    }

    fn compaction_summary(&self, dropped: &[Message], latest_user: Option<usize>) -> String {
        let mut remaining = if self.context_window == 0 {
            2048
        } else {
            (self.context_window / 10).min(2048)
        };
        let mut excerpts = Vec::new();
        for (index, message) in dropped.iter().enumerate().rev() {
            let text_parts: Vec<_> = message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::Text(text)
                        if message.role == Role::User
                            && !text.synthetic
                            && !text.text.trim().is_empty() =>
                    {
                        Some(text.text.as_str())
                    }
                    Part::Compaction(compaction) => compaction
                        .summary
                        .as_deref()?
                        .strip_prefix(CARRIED_USER_MESSAGES),
                    _ => None,
                })
                .filter(|text| !text.is_empty())
                .collect();
            if text_parts.is_empty() {
                continue;
            }
            let tokens = text_parts.iter().fold(0u32, |tokens, text| {
                tokens
                    .saturating_add(crate::manifest::count_tokens(text, &self.model_id))
                    .saturating_add(2)
            });
            if tokens <= remaining || Some(index) == latest_user {
                remaining = remaining.saturating_sub(tokens);
                excerpts.push(text_parts.join("\n\n"));
            }
        }

        // A marker's persisted summary contains verbatim user excerpts.
        // The transcript remains the source for older material.
        excerpts.reverse();
        format!("{CARRIED_USER_MESSAGES}{}", excerpts.join("\n\n---\n\n"))
    }

    async fn commit_compaction(
        &self,
        messages: &[Message],
        flags: &[FlaggedFile],
        state_path: Option<&std::path::Path>,
    ) -> Result<(), String> {
        if let Some(path) = state_path {
            mew_tools::tools::flag_important::save_flagged_files(path, flags)
                .await
                .map_err(|error| format!("Could not save flagged files: {error}"))?;
        }
        if let Some(session) = &self.session {
            let marker = messages
                .iter()
                .find(|message| is_compaction_message(message))
                .expect("compacted history includes a marker");
            session
                .lock()
                .await
                .write_context_marker(marker)
                .await
                .map_err(|error| format!("Could not save context compaction: {error}"))?;
        }
        *self.messages.lock().await = messages.to_vec();
        self.token_count_cache.lock().unwrap().clear();
        Ok(())
    }

    /// Compact the context immediately, regardless of token threshold.
    /// Returns the number of messages removed.
    pub async fn compact_context(&mut self) -> Result<usize, String> {
        self.compact_context_with_instructions(None)
            .await
            .map(|(removed, _)| removed)
    }

    /// Compact the context immediately with optional user focus instructions.
    /// Returns the number of messages removed and the generated summary.
    pub async fn compact_context_with_instructions(
        &mut self,
        instructions: Option<&str>,
    ) -> Result<(usize, Option<String>), String> {
        let (tools, _) = self.request_tool_defs();
        let default_max_tokens: Option<i32> = if self.default_max_output_tokens > 0 {
            Some(self.default_max_output_tokens.clamp(1, i32::MAX as i64) as i32)
        } else {
            None
        };
        let mut request = Request {
            session_id: Some(self.session_id),
            messages: self.prepare_messages().await,
            tools,
            system: self.request_system().await,
            params: default_max_tokens.map(|max_tokens| mew_provider::ChatParams {
                temperature: None,
                top_p: None,
                max_tokens: Some(max_tokens),
                tool_choice: None,
            }),
            ..Request::default()
        };
        let manifest = self.request_manifest(&request);
        let over_budget = self.context_window > 0
            && estimated_request_tokens(&request, &manifest) > self.context_window;
        let mut start = compaction_start(&request.messages, self.keep_turns);
        if over_budget && request.messages[..start].iter().all(is_compaction_message) {
            start = compaction_start(&request.messages, 1);
        }
        if request.messages[..start].iter().all(is_compaction_message) {
            return Ok((0, None));
        }
        self.fit_request_context_with_instructions(&mut request, true, instructions)
            .await
            .map(|(_, removed, summary)| (removed, summary))
    }
}

fn clone_without_manifest(message: &Message) -> Message {
    let assistant = message
        .assistant
        .as_ref()
        .map(|meta| mew_message::AssistantMeta {
            provider_id: meta.provider_id.clone(),
            model_id: meta.model_id.clone(),
            cost: meta.cost,
            tokens: meta.tokens,
            finish: meta.finish,
            error: meta.error.clone(),
            manifest: None,
            nested_tool_calls: meta.nested_tool_calls.clone(),
        });
    Message {
        id: message.id,
        session_id: message.session_id,
        role: message.role,
        parts: message.parts.clone(),
        time: message.time.clone(),
        assistant,
    }
}

fn clone_messages_without_manifests(messages: &[Message]) -> Vec<Message> {
    messages.iter().map(clone_without_manifest).collect()
}

fn estimated_request_tokens(request: &Request, manifest: &mew_message::TurnManifest) -> u32 {
    let output = request
        .params
        .as_ref()
        .and_then(|params| params.max_tokens)
        .unwrap_or_default()
        .max(0) as u32;
    // Account for per-message and per-tool framing outside the textual counts.
    let framing = (request.messages.len() + request.tools.len()).saturating_mul(4) as u32;
    manifest
        .segments
        .iter()
        .fold(output.saturating_add(framing), |total, segment| {
            total.saturating_add(segment.tokens)
        })
}

fn context_window_error(window: u32) -> String {
    format!(
        "The request and reserved response are estimated to exceed the {window}-token context window. Shorten the prompt or attachments, reduce the response limit, or switch to a larger model."
    )
}

pub(crate) const CONTEXT_CLEARED_TEXT: &str =
    "Context cleared. The model starts fresh; prior turns are no longer visible to it.";
const GOAL_CONTINUATION_TAG: &str = "<goal_continuation";
const CARRIED_USER_MESSAGES: &str = "Earlier context was compacted. This record contains a limited selection of earlier user messages. The full conversation remains in the transcript.\n\n";

fn render_compaction_summary(messages: &mut [Message]) {
    for message in messages {
        let Some(summary) = message.parts.iter().find_map(|part| match part {
            Part::Compaction(part) => part
                .summary
                .as_ref()
                .filter(|summary| !summary.trim().is_empty()),
            _ => None,
        }) else {
            continue;
        };
        let rendered = if summary.starts_with(CARRIED_USER_MESSAGES) {
            summary.clone()
        } else {
            format!("{}\n\n{summary}", mew_prompts::compact::summary_prefix())
        };
        // User excerpts keep their original instruction priority. The
        // transcript stores only the marker, so resumed requests render the
        // same text without exposing an extra chat row.
        message.role = Role::User;
        message.parts.push(Part::Text(TextPart {
            base: PartBase {
                id: message.id,
                message_id: message.id,
                session_id: message.session_id,
            },
            text: rendered,
            synthetic: true,
        }));
    }
}

/// Keep the provider's tool array byte-stable when the registry was built
/// from a map. Providers include tool definitions in their cacheable prompt
/// prefix, so map iteration order must never become cache churn.
fn sort_tool_defs(defs: &mut [ToolDef]) {
    defs.sort_unstable_by(|left, right| left.name.cmp(&right.name));
}

/// Strip empty text parts from assistant messages so providers don't choke on
/// spurious empty content blocks before tool calls.
pub(crate) fn strip_empty_text_parts(messages: &mut [Message]) {
    for msg in messages.iter_mut() {
        if msg.role == Role::Assistant {
            msg.parts.retain(|p| match p {
                Part::Text(pt) => !pt.text.is_empty(),
                _ => true,
            });
        }
    }
}

/// Return the first message that should remain visible after compaction.
///
/// The count is a soft lower bound: if it would leave a tool result without
/// the assistant message that issued its call, the boundary moves backward to
/// keep that call/result pair together. Orphaned tool-result-only messages are
/// skipped when older compaction has already removed their call.
pub(crate) fn compaction_start(messages: &[Message], keep_count: usize) -> usize {
    let mut start = messages.len().saturating_sub(keep_count);

    loop {
        if start >= messages.len() {
            return start;
        }

        let mut rewind_to = None;
        let mut orphan_result = false;
        for message in &messages[start..] {
            for part in &message.parts {
                let Part::ToolResult(result) = part else {
                    continue;
                };

                if let Some(call_index) = messages[..start]
                    .iter()
                    .position(|candidate| has_tool_call(candidate, &result.call_id))
                {
                    rewind_to =
                        Some(rewind_to.map_or(call_index, |index: usize| index.min(call_index)));
                } else if !messages[start..]
                    .iter()
                    .any(|candidate| has_tool_call(candidate, &result.call_id))
                    && message
                        .parts
                        .iter()
                        .all(|part| matches!(part, Part::ToolResult(_)))
                {
                    orphan_result = true;
                }
            }
        }

        if let Some(index) = rewind_to {
            if index < start {
                start = index;
                continue;
            }
        }

        if orphan_result {
            start += 1;
            continue;
        }

        return start;
    }
}

fn has_tool_call(message: &Message, call_id: &str) -> bool {
    message
        .parts
        .iter()
        .any(|part| matches!(part, Part::ToolCall(call) if call.call_id == call_id))
}

fn is_compaction_message(message: &Message) -> bool {
    message
        .parts
        .iter()
        .any(|part| matches!(part, Part::Compaction(_)))
}

/// Repair orphaned Pending tool calls in the message history.
///
/// When a session is interrupted mid-turn (crash, kill, daemon restart),
/// the assistant message may carry `ToolCallPart`s in `Pending` state with
/// no corresponding `ToolResultPart` in any subsequent user message. Wire
/// builders skip Pending calls, but this function also transitions them to
/// `Error` state and appends matching `ToolResultPart`s so the session
/// history stays consistent and the model sees what happened.
pub(crate) fn repair_orphaned_tool_calls(
    messages: &mut Vec<Message>,
    session_id: mew_message::SessionId,
) {
    // Collect call_ids that already have a ToolResultPart somewhere in history.
    let mut resolved: std::collections::HashSet<String> = std::collections::HashSet::new();
    for msg in messages.iter() {
        for part in &msg.parts {
            if let Part::ToolResult(tr) = part {
                resolved.insert(tr.call_id.clone());
            }
        }
    }

    // Find orphaned Pending tool calls and collect their call_ids + assistant
    // message indices so we can patch them in place. Running tool calls are
    // already skipped by the wire builders, so they don't need repair here.
    let now = chrono::Utc::now().timestamp();
    let mut to_repair: Vec<(usize, String)> = Vec::new();
    for (i, msg) in messages.iter().enumerate() {
        if msg.role != Role::Assistant {
            continue;
        }
        for part in &msg.parts {
            if let Part::ToolCall(tc) = part {
                if matches!(tc.state, ToolState::Pending(_)) && !resolved.contains(&tc.call_id) {
                    to_repair.push((i, tc.call_id.clone()));
                }
            }
        }
    }

    if to_repair.is_empty() {
        return;
    }

    tracing::info!(
        count = to_repair.len(),
        "repairing orphaned pending tool calls on session load"
    );

    // Transition each orphaned Pending call to Error state.
    for (msg_idx, call_id) in &to_repair {
        let msg = &mut messages[*msg_idx];
        for part in &mut msg.parts {
            if let Part::ToolCall(tc) = part {
                if tc.call_id == *call_id {
                    let input = tc.state.input().clone();
                    tc.state = ToolState::Error(ToolStateError {
                        input,
                        error: "interrupted: session was resumed before this tool call completed"
                            .to_string(),
                        time: ToolTime {
                            start: now,
                            end: Some(now),
                        },
                    });
                }
            }
        }
    }

    // Append a user message with the missing ToolResultParts so the
    // conversation alternation (assistant → user) is maintained and the
    // wire builders find a result for each call_id.
    let result_parts: Vec<Part> = to_repair
        .iter()
        .map(|(_, call_id)| {
            Part::ToolResult(ToolResultPart {
                base: PartBase {
                    id: Ulid::new(),
                    message_id: Ulid::new(),
                    session_id,
                },
                call_id: call_id.clone(),
            })
        })
        .collect();

    let result_msg = Message {
        id: Ulid::new(),
        session_id,
        role: Role::User,
        parts: result_parts,
        time: Time {
            created: now,
            completed: None,
        },
        assistant: None,
    };

    // Insert the result message after the last orphaned assistant message.
    let insert_after = to_repair.last().unwrap().0;
    messages.insert(insert_after + 1, result_msg);
}

/// Rebuild the model-visible context from the lossless session history.
///
/// Compaction markers are appended after the messages they replace. The
/// marker's `tail_start_id` identifies the first surviving message, so resume
/// can keep the complete JSONL log while presenting the same compacted prefix
/// that was used before shutdown.
/// True if `message` is a persisted context-reset marker.
pub fn is_context_cleared_marker(message: &Message) -> bool {
    message.role == Role::User
        && matches!(message.parts.as_slice(), [Part::Text(text)]
            if text.synthetic && text.text == CONTEXT_CLEARED_TEXT)
}

pub(crate) fn context_from_history(mut history: Vec<Message>) -> Vec<Message> {
    if let Some(cleared) = history.iter().rposition(is_context_cleared_marker) {
        history.drain(..=cleared);
    }
    let Some((marker_index, tail_start_id)) =
        history
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, message)| {
                message.parts.iter().find_map(|part| match part {
                    Part::Compaction(compaction) => Some((index, compaction.tail_start_id)),
                    _ => None,
                })
            })
    else {
        return history;
    };

    let marker = history[marker_index].clone();
    let mut context = marker
        .parts
        .iter()
        .find_map(|part| match part {
            Part::Compaction(compaction) => Some(compaction.preserved_context.clone()),
            _ => None,
        })
        .unwrap_or_default();
    context.push(marker);

    if let Some(tail_start_id) = tail_start_id {
        if let Some(tail_index) = history
            .iter()
            .position(|message| message.id == tail_start_id)
        {
            if tail_index < marker_index {
                context.extend(
                    history[tail_index..marker_index]
                        .iter()
                        .filter(|message| !is_compaction_message(message))
                        .cloned(),
                );
                context.extend(history[marker_index + 1..].iter().cloned());
                return context;
            }

            context.extend(
                history[tail_index..]
                    .iter()
                    .filter(|message| !is_compaction_message(message))
                    .cloned(),
            );
            return context;
        }
    }

    context.extend(history[marker_index + 1..].iter().cloned());
    context
}

fn resolve_blob_attachments(messages: &mut [Message]) {
    let store = mew_session::BlobStore::default_store();
    for message in messages {
        for part in &mut message.parts {
            if let Part::File(file) = part {
                if let Some(id) = mew_session::parse_blob_id(&file.url) {
                    if let Ok(bytes) = store.get(id) {
                        let mime = if file.mime.is_empty() {
                            "application/octet-stream"
                        } else {
                            file.mime.as_str()
                        };
                        file.url = mew_session::encode_data_url(mime, &bytes);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mew_message::{
        CompactionPart, PartBase, TextPart, ToolCallPart, ToolResultPart, ToolState,
        ToolStateCompleted, ToolTime,
    };

    fn text_part(text: &str) -> Part {
        Part::Text(TextPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: ulid::Ulid::new(),
                session_id: ulid::Ulid::new(),
            },
            text: text.to_string(),
            synthetic: false,
        })
    }

    fn tool_call_part() -> Part {
        Part::ToolCall(ToolCallPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: ulid::Ulid::new(),
                session_id: ulid::Ulid::new(),
            },
            tool_name: "bash".to_string(),
            call_id: "call_1".to_string(),
            state: ToolState::Completed(ToolStateCompleted {
                input: serde_json::json!({"command": "ls"}),
                output: "ok".to_string(),
                metadata: None,
                diff: None,
                images: vec![],
                time: ToolTime {
                    start: 0,
                    end: Some(0),
                },
            }),
            raw_input: "{}".to_string(),
        })
    }

    fn make_msg(role: Role, parts: Vec<Part>) -> Message {
        Message {
            id: ulid::Ulid::new(),
            session_id: ulid::Ulid::new(),
            role,
            parts,
            time: Time {
                created: 0,
                completed: Some(0),
            },
            assistant: None,
        }
    }

    #[test]
    fn strips_empty_text_from_assistant_messages() {
        let mut messages = vec![make_msg(
            Role::Assistant,
            vec![text_part(""), tool_call_part()],
        )];
        strip_empty_text_parts(&mut messages);
        assert_eq!(messages[0].parts.len(), 1);
        assert!(matches!(&messages[0].parts[0], Part::ToolCall(_)));
    }

    #[test]
    fn keeps_nonempty_text_in_assistant_messages() {
        let mut messages = vec![make_msg(
            Role::Assistant,
            vec![text_part("let me check"), tool_call_part()],
        )];
        strip_empty_text_parts(&mut messages);
        assert_eq!(messages[0].parts.len(), 2);
    }

    #[test]
    fn does_not_touch_user_messages() {
        let mut messages = vec![make_msg(Role::User, vec![text_part("")])];
        strip_empty_text_parts(&mut messages);
        assert_eq!(messages[0].parts.len(), 1);
    }

    #[test]
    fn handles_empty_parts_vec() {
        let mut messages = vec![make_msg(Role::Assistant, vec![])];
        strip_empty_text_parts(&mut messages);
        assert!(messages[0].parts.is_empty());
    }

    #[test]
    fn compaction_boundary_keeps_tool_call_with_result() {
        let tool_call = make_msg(Role::Assistant, vec![tool_call_part()]);
        let call_id = match &tool_call.parts[0] {
            Part::ToolCall(part) => part.call_id.clone(),
            _ => unreachable!(),
        };
        let tool_result = make_msg(
            Role::User,
            vec![Part::ToolResult(ToolResultPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: ulid::Ulid::new(),
                    session_id: ulid::Ulid::new(),
                },
                call_id,
            })],
        );
        let messages = vec![
            make_msg(Role::User, vec![text_part("old")]),
            tool_call,
            tool_result,
        ];

        assert_eq!(compaction_start(&messages, 1), 1);
    }

    #[test]
    fn rebuilds_context_from_persisted_compaction_marker() {
        let old = make_msg(Role::User, vec![text_part("old")]);
        let kept = make_msg(Role::User, vec![text_part("kept")]);
        // Newer sessions tag the compaction marker as a synthetic
        // System message (the wire still filters it out regardless of
        // role because the filter checks for the Compaction part, not
        // the role). Older sessions may serialize it as User — the
        // filter handles both, but the old role is no longer produced.
        let marker = make_msg(
            Role::System,
            vec![Part::Compaction(CompactionPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: ulid::Ulid::new(),
                    session_id: ulid::Ulid::new(),
                },
                auto: true,
                overflow: false,
                tail_start_id: Some(kept.id),
                summary: None,
                removed_count: Some(1),
                preserved_context: Vec::new(),
            })],
        );
        let marker_id = marker.id;
        let old_id = old.id;
        let after = make_msg(Role::Assistant, vec![text_part("after")]);

        let context = context_from_history(vec![old, kept.clone(), marker, after.clone()]);

        assert_eq!(context.len(), 3);
        assert!(context.iter().all(|message| message.id != old_id));
        assert_eq!(context[0].id, marker_id);
        assert_eq!(context[1].id, kept.id);
        assert_eq!(context[2].id, after.id);
    }

    fn pending_tool_call(call_id: &str) -> Part {
        Part::ToolCall(ToolCallPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: ulid::Ulid::new(),
                session_id: ulid::Ulid::new(),
            },
            tool_name: "bash".to_string(),
            call_id: call_id.to_string(),
            state: ToolState::Pending(mew_message::ToolStatePending {
                input: serde_json::json!({"command": "ls"}),
                time: ToolTime {
                    start: 0,
                    end: None,
                },
            }),
            raw_input: "{}".to_string(),
        })
    }

    #[test]
    fn repair_orphaned_tool_calls_transitions_pending_to_error() {
        // An assistant message with a Pending tool call and no matching
        // ToolResultPart should be repaired: the call transitions to Error
        // and a user message with the matching ToolResultPart is appended.
        let mut messages = vec![make_msg(
            Role::Assistant,
            vec![text_part("let me check"), pending_tool_call("call_orphan")],
        )];
        let session_id = messages[0].session_id;

        repair_orphaned_tool_calls(&mut messages, session_id);

        // The assistant message now has an Error-state tool call.
        let Part::ToolCall(tc) = &messages[0].parts[1] else {
            panic!("expected tool call");
        };
        let ToolState::Error(ref e) = tc.state else {
            panic!("expected error state, got {:?}", tc.state);
        };
        assert!(e.error.contains("interrupted"));

        // A new user message was appended with the matching ToolResultPart.
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].role, Role::User);
        let Part::ToolResult(tr) = &messages[1].parts[0] else {
            panic!("expected tool result");
        };
        assert_eq!(tr.call_id, "call_orphan");
    }

    #[test]
    fn repair_orphaned_tool_calls_skips_already_resolved() {
        // A Pending tool call that already has a matching ToolResultPart
        // should not be touched (the result is already in the conversation).
        let tool_result = make_msg(
            Role::User,
            vec![Part::ToolResult(ToolResultPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: ulid::Ulid::new(),
                    session_id: ulid::Ulid::new(),
                },
                call_id: "call_resolved".to_string(),
            })],
        );
        let mut messages = vec![
            make_msg(Role::Assistant, vec![pending_tool_call("call_resolved")]),
            tool_result,
        ];
        let session_id = messages[0].session_id;

        repair_orphaned_tool_calls(&mut messages, session_id);

        // Nothing was added — the call already had a result.
        assert_eq!(messages.len(), 2);
        // The tool call is still Pending (no Error transition).
        let Part::ToolCall(tc) = &messages[0].parts[0] else {
            panic!("expected tool call");
        };
        assert!(matches!(tc.state, ToolState::Pending(_)));
    }

    #[test]
    fn repair_orphaned_tool_calls_collects_multiple_orphans() {
        // Multiple Pending tool calls on the same assistant message should
        // all be repaired in a single user message.
        let messages = make_msg(
            Role::Assistant,
            vec![pending_tool_call("call_a"), pending_tool_call("call_b")],
        );
        let session_id = messages.session_id;
        let mut msgs = vec![messages];

        repair_orphaned_tool_calls(&mut msgs, session_id);

        assert_eq!(msgs.len(), 2);
        let Part::ToolCall(tc_a) = &msgs[0].parts[0] else {
            panic!();
        };
        let Part::ToolCall(tc_b) = &msgs[0].parts[1] else {
            panic!();
        };
        assert!(matches!(tc_a.state, ToolState::Error(_)));
        assert!(matches!(tc_b.state, ToolState::Error(_)));

        // Both results in the appended user message.
        assert_eq!(msgs[1].parts.len(), 2);
        let mut call_ids: Vec<&str> = msgs[1]
            .parts
            .iter()
            .filter_map(|p| {
                if let Part::ToolResult(tr) = p {
                    Some(tr.call_id.as_str())
                } else {
                    None
                }
            })
            .collect();
        call_ids.sort();
        assert_eq!(call_ids, vec!["call_a", "call_b"]);
    }

    #[test]
    fn clone_messages_without_manifests_strips_only_manifest() {
        let mut msg = make_msg(Role::Assistant, vec![]);
        let manifest = mew_message::TurnManifest {
            model: "m".into(),
            context_window: 1000,
            input_tokens: Some(10),
            output_tokens: Some(5),
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            segments: vec![],
        };
        let nested = mew_message::NestedToolCall {
            parent_call_id: "p1".into(),
            call_id: "c1".into(),
            tool_name: "read".into(),
            input: serde_json::json!({"path": "a"}),
            status: mew_message::NestedToolStatus::Completed,
            error: None,
            output_bytes: Some(0),
        };
        msg.assistant = Some(mew_message::AssistantMeta {
            provider_id: "prov".into(),
            model_id: "mod".into(),
            cost: 1.5,
            tokens: mew_message::Tokens {
                input: 10,
                output: 5,
                ..Default::default()
            },
            finish: Some(mew_message::Finish::Stop),
            error: Some(mew_message::MessageError {
                kind: ErrorKind::Unknown,
                message: "oops".into(),
            }),
            manifest: Some(manifest),
            nested_tool_calls: vec![nested.clone()],
        });

        let cloned = clone_messages_without_manifests(&[msg.clone()]);
        let meta = cloned[0].assistant.as_ref().unwrap();
        assert!(meta.manifest.is_none());
        assert_eq!(meta.provider_id, "prov");
        assert_eq!(meta.model_id, "mod");
        assert_eq!(meta.cost, 1.5);
        assert_eq!(meta.tokens.input, 10);
        assert_eq!(meta.finish, Some(mew_message::Finish::Stop));
        assert_eq!(meta.error.as_ref().unwrap().message, "oops");
        assert_eq!(meta.nested_tool_calls, vec![nested]);
        assert!(msg.assistant.as_ref().unwrap().manifest.is_some());
    }
}
