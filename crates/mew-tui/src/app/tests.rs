use super::*;

#[test]
fn format_cwd_preserves_home_component_boundaries_and_unicode() {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    assert_eq!(format_cwd(&home), "~");
    assert_eq!(
        format_cwd(&home.join("projects/日本語")),
        "~/projects/日本語"
    );
    let sibling = std::path::PathBuf::from(format!("{}-other/work", home.display()));
    assert_eq!(format_cwd(&sibling), sibling.display().to_string());
    assert_eq!(
        format_cwd(std::path::Path::new("/tmp/project")),
        "/tmp/project"
    );
}

#[test]
fn project_picker_abbreviates_the_home_path_without_changing_its_identity() {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let path = home.join("projects/日本語").display().to_string();
    let mut app = App::new();
    app.projects = vec![mew_protocol::ProjectInfo {
        path: path.clone(),
        display_name: "日本語".into(),
        session_count: 1,
        last_used_at: None,
        pinned: false,
    }];
    app.open_project_picker();
    let item = &app.picker.as_ref().unwrap().items[0];
    assert_eq!(item.id, path);
    assert_eq!(
        item.description,
        "~/projects/日本語  ·  1 sessions  ·  last: —"
    );
}

#[test]
fn session_context_keeps_missing_project_and_invalid_time_explicit() {
    let session: mew_protocol::SessionInfo = serde_json::from_value(serde_json::json!({
        "session_id": "work", "state": "idle", "created_at": 0,
        "client_count": 0, "cwd": "", "last_message_at": i64::MAX,
        "pending_permissions": 1, "pending_questions": 2
    }))
    .unwrap();
    let context = App::new().session_context(&session);
    assert_eq!(context.path, "Project unavailable");
    assert_eq!(context.metadata, "1 approval · 2 questions");
}

#[test]
fn daemon_session_error_is_visible_without_an_active_prompt() {
    let mut app = App::new();
    let message = "failed to load session history";

    app.apply_daemon_notification(&mew_protocol::ServerMessage::Error {
        message: message.into(),
    });

    assert_eq!(
        app.alert.as_ref().map(|(text, _)| text.as_str()),
        Some(message)
    );
}

#[test]
fn daemon_history_pages_preserve_order_and_follow_latest_messages() {
    let mut app = App::new();
    app.status.session_id = "active".into();
    app.push_user("older".into(), Vec::new());
    app.push_user("newer".into(), Vec::new());
    let messages = app.messages().to_vec();
    app.push_user("previous session".into(), Vec::new());
    app.auto_scroll = false;

    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionHistoryPage {
        session_id: "active".into(),
        messages: messages[1..].to_vec(),
        next_cursor: Some(1),
        replace: true,
    });
    assert_eq!(app.messages(), &messages[1..]);
    assert!(app.auto_scroll);
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionHistoryPage {
        session_id: "active".into(),
        messages: messages[..1].to_vec(),
        next_cursor: None,
        replace: false,
    });

    assert_eq!(app.messages(), messages.as_slice());
    assert!(app.auto_scroll);
}

#[test]
fn daemon_older_history_page_preserves_manual_scroll() {
    for append_before_prepend in [true, false] {
        let mut app = App::new();
        app.status.session_id = "active".into();
        for index in 0..5 {
            app.push_user(format!("message {index}"), Vec::new());
        }
        let messages = app.messages().to_vec();
        app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionHistoryPage {
            session_id: "active".into(),
            messages: messages[2..].to_vec(),
            next_cursor: Some(2),
            replace: true,
        });
        app.ensure_chat_rendered(42, 44, 4);
        app.scroll_up(2);
        let visible = app.chat_rows[app.scroll as usize..app.scroll as usize + 4].to_vec();

        if append_before_prepend {
            app.push_user("live tail".into(), Vec::new());
        }
        app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionHistoryPage {
            session_id: "active".into(),
            messages: messages[..2].to_vec(),
            next_cursor: None,
            replace: false,
        });
        if !append_before_prepend {
            app.push_user("live tail".into(), Vec::new());
        }
        app.ensure_chat_rendered(42, 44, 4);

        assert!(!app.auto_scroll);
        assert_eq!(
            &app.chat_rows[app.scroll as usize..app.scroll as usize + 4],
            visible.as_slice()
        );
    }
}

#[test]
fn daemon_history_pages_from_another_session_do_not_change_transcript() {
    let mut app = App::new();
    app.status.session_id = "active".into();
    app.push_user("current session".into(), Vec::new());
    let messages = app.messages().to_vec();
    app.auto_scroll = false;
    for replace in [true, false] {
        app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionHistoryPage {
            session_id: "previous".into(),
            messages: Vec::new(),
            next_cursor: Some(10),
            replace,
        });

        assert_eq!(app.messages(), messages.as_slice());
        assert!(!app.auto_scroll);
    }
}

fn daemon_permission(
    tool_name: &str,
) -> (
    AgentEvent,
    tokio::sync::oneshot::Receiver<mew_hooks::PermissionDecision>,
) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    (
        AgentEvent::PermissionRequest {
            call: mew_hooks::ToolCall {
                tool_name: tool_name.into(),
                call_id: "call".into(),
                input: serde_json::json!({}),
            },
            tx,
        },
        rx,
    )
}

#[test]
fn nested_tool_updates_stay_attached_to_the_python_call() {
    let mut app = App::new();
    let session_id = ulid::Ulid::new();
    let message_id = ulid::Ulid::new();
    app.push_message(mew_message::Message {
        id: message_id,
        session_id,
        role: mew_message::Role::Assistant,
        parts: vec![mew_message::Part::ToolCall(mew_message::ToolCallPart {
            base: mew_message::PartBase {
                id: ulid::Ulid::new(),
                message_id,
                session_id,
            },
            tool_name: "python".into(),
            call_id: "py".into(),
            state: mew_message::ToolState::Pending(mew_message::ToolStatePending {
                input: serde_json::json!({"source":"pass"}),
                time: mew_message::ToolTime {
                    start: 0,
                    end: None,
                },
            }),
            raw_input: String::new(),
        })],
        time: mew_message::Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    });
    app.handle_agent_event(AgentEvent::NestedToolStart {
        parent_call_id: "py".into(),
        call_id: "py:1".into(),
        tool_name: "write".into(),
        input: serde_json::json!({"path":"blocked.txt"}),
    });
    app.handle_agent_event(AgentEvent::NestedToolEnd {
        parent_call_id: "py".into(),
        call_id: "py:1".into(),
        success: false,
        error: Some("permission denied".into()),
        output_bytes: None,
    });
    let calls = &app.messages()[0]
        .assistant
        .as_ref()
        .unwrap()
        .nested_tool_calls;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool_name, "write");
    assert_eq!(calls[0].status, mew_message::NestedToolStatus::Error);
    assert_eq!(calls[0].error.as_deref(), Some("permission denied"));
}

#[test]
fn daemon_required_actions_deduplicate_and_resolve_only_matching_ids() {
    let mut app = App::new();
    app.daemon_mode = true;
    let (permission, mut permission_rx) = daemon_permission("bash");
    app.handle_daemon_required_action("p".into(), permission);
    let (duplicate, _) = daemon_permission("duplicate");
    app.handle_daemon_required_action("p".into(), duplicate);
    let (tx, mut goal_rx) = tokio::sync::oneshot::channel();
    app.handle_daemon_required_action(
        "g".into(),
        AgentEvent::GoalProposed {
            call_id: "goal-call".into(),
            objective: "finish the task".into(),
            tx,
        },
    );

    app.apply_daemon_notification(&mew_protocol::ServerMessage::RequestResolved {
        request_id: "unknown".into(),
    });
    assert_eq!(app.permission.as_ref().unwrap().tool_name, "bash");
    assert_eq!(app.mode, Mode::PermissionPrompt);
    app.apply_daemon_notification(&mew_protocol::ServerMessage::RequestResolved {
        request_id: "p".into(),
    });

    assert!(matches!(
        permission_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert!(app.permission.is_none());
    assert_eq!(app.mode, Mode::GoalProposal);
    assert_eq!(
        app.goal_proposal.as_ref().unwrap().objective,
        "finish the task"
    );
    app.apply_daemon_notification(&mew_protocol::ServerMessage::RequestResolved {
        request_id: "g".into(),
    });
    assert!(matches!(
        goal_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert!(app.goal_proposal.is_none());
    assert_eq!(app.mode, Mode::Normal);
}

#[test]
fn daemon_required_actions_clear_on_attach_before_replay() {
    let mut app = App::new();
    let (permission, mut rx) = daemon_permission("bash");
    app.handle_daemon_required_action("old".into(), permission);
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionReady {
        session_id: "new-session".into(),
        cwd: None,
        scratch: false,
        model: None,
        provider: None,
        permission_mode: None,
    });
    assert!(matches!(
        rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert!(app.permission.is_none());
    assert_eq!(app.mode, Mode::Normal);
    let (replayed, _) = daemon_permission("read");
    app.handle_daemon_required_action("old".into(), replayed);
    assert_eq!(app.permission.as_ref().unwrap().tool_name, "read");
}

#[test]
fn daemon_required_action_response_advances_to_the_next_question() {
    let mut app = App::new();
    app.daemon_mode = true;
    let (permission, mut rx) = daemon_permission("bash");
    app.handle_daemon_required_action("p".into(), permission);
    let (tx, _) = tokio::sync::oneshot::channel();
    app.handle_daemon_required_action(
        "q".into(),
        AgentEvent::AskUser {
            call_id: "question-call".into(),
            questions: vec![AskUserQuestion {
                prompt: "pick a route".into(),
                options: vec![],
            }],
            tx,
        },
    );

    app.send_permission_decision(mew_hooks::PermissionDecision::AllowOnce);

    assert_eq!(
        rx.try_recv().unwrap(),
        mew_hooks::PermissionDecision::AllowOnce
    );
    assert_eq!(app.mode, Mode::UserQuestion);
    assert_eq!(
        app.user_question.as_ref().unwrap().questions[0].prompt,
        "pick a route"
    );
    app.apply_daemon_notification(&mew_protocol::ServerMessage::RequestResolved {
        request_id: "p".into(),
    });
    assert_eq!(app.mode, Mode::UserQuestion);
}

#[test]
fn daemon_idle_clears_cancellation_only_for_the_attached_session_without_finishing_stream() {
    let mut app = App::new();
    app.daemon_mode = true;
    app.status.session_id = "active".into();
    app.cancelling = true;
    app.streaming = true;
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionActivityChanged {
        session_id: "other".into(),
        activity: mew_protocol::SessionState::Idle,
        cancelled: false,
    });
    assert!(app.cancelling);
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionActivityChanged {
        session_id: "active".into(),
        activity: mew_protocol::SessionState::Running,
        cancelled: false,
    });
    assert!(app.cancelling);

    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionActivityChanged {
        session_id: "active".into(),
        activity: mew_protocol::SessionState::Idle,
        cancelled: false,
    });

    assert!(!app.cancelling);
    assert!(app.streaming);
}

/// Open a picker with an explicit item list, so rendering and scroll
/// mechanics tests don't depend on the real filesystem or catalog contents.
fn open_test_picker(app: &mut App, kind: &str, items: Vec<PickerItem>) {
    app.mode = Mode::CommandPalette;
    app.picker = Some(PickerState {
        kind: kind.into(),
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

#[test]
fn test_parse_file_mentions_basic() {
    let text = "fix the bug in @src/main.rs";
    let mentions = parse_file_mentions(text);
    assert_eq!(mentions, vec!["src/main.rs"]);
}

#[test]
fn test_parse_file_mentions_multiple() {
    let text = "compare @a.txt and @b.txt";
    let mentions = parse_file_mentions(text);
    assert_eq!(mentions, vec!["a.txt", "b.txt"]);
}

#[test]
fn test_parse_file_mentions_with_punctuation() {
    let text = "check @README.md, then @Cargo.toml.";
    let mentions = parse_file_mentions(text);
    assert_eq!(mentions, vec!["README.md", "Cargo.toml"]);
}

#[test]
fn test_parse_file_mentions_none() {
    let text = "no mentions here";
    let mentions = parse_file_mentions(text);
    assert!(mentions.is_empty());
}

// --- Skill reference parser tests ---

#[test]
fn test_parse_namespace_refs_skill() {
    let refs = parse_namespace_refs("use @skill:clarify for this");
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].kind, "skill");
    assert_eq!(refs[0].value, "clarify");
    assert_eq!(refs[0].raw, "@skill:clarify");
}

#[test]
fn test_parse_namespace_refs_model() {
    let refs = parse_namespace_refs("use @model:openai/gpt-4o");
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].kind, "model");
    assert_eq!(refs[0].value, "openai/gpt-4o");
    assert_eq!(refs[0].raw, "@model:openai/gpt-4o");
}

#[test]
fn test_parse_namespace_refs_subagent() {
    let refs = parse_namespace_refs("spawn @subagent:researcher");
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].kind, "subagent");
    assert_eq!(refs[0].value, "researcher");
    assert_eq!(refs[0].raw, "@subagent:researcher");
}

#[test]
fn test_parse_namespace_refs_multiple() {
    let refs = parse_namespace_refs("@skill:clarify and @model:openai/gpt-4o and @subagent:coder");
    assert_eq!(refs.len(), 3);
    assert_eq!(refs[0].kind, "skill");
    assert_eq!(refs[1].kind, "model");
    assert_eq!(refs[2].kind, "subagent");
}

#[test]
fn test_parse_namespace_refs_none() {
    assert!(parse_namespace_refs("no refs here").is_empty());
    assert!(parse_namespace_refs("@src/main.rs is a file mention").is_empty());
}

#[test]
fn test_parse_namespace_refs_trailing_punct() {
    let refs = parse_namespace_refs("use @skill:clarify.");
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].value, "clarify");
}

#[test]
fn test_file_mentions_skip_namespaces() {
    let mentions = parse_file_mentions(
        "@skill:clarify @model:openai/gpt-4o @subagent:researcher @src/main.rs",
    );
    assert_eq!(mentions, vec!["src/main.rs"]);
}

#[test]
fn test_permissions_slash_with_no_arg_opens_picker() {
    let app = App::new();
    let result = app.handle_slash("/permissions");
    assert!(matches!(result, SlashResult::PermissionModeMenu));
}

#[test]
fn test_permissions_slash_with_dangerous_arg() {
    let app = App::new();
    let result = app.handle_slash("/permissions dangerous");
    assert!(matches!(
        result,
        SlashResult::SetPermissionMode(mew_hooks::PermissionMode::Dangerous)
    ));
}

#[test]
fn test_permissions_slash_with_standard_arg() {
    let app = App::new();
    let result = app.handle_slash("/permissions standard");
    assert!(matches!(
        result,
        SlashResult::SetPermissionMode(mew_hooks::PermissionMode::Standard)
    ));
}

#[test]
fn test_permissions_slash_with_permissive_arg() {
    let app = App::new();
    let result = app.handle_slash("/permissions permissive");
    assert!(matches!(
        result,
        SlashResult::SetPermissionMode(mew_hooks::PermissionMode::Permissive)
    ));
}

#[test]
fn test_permissions_slash_with_auto_arg() {
    let app = App::new();
    let result = app.handle_slash("/permissions auto");
    assert!(matches!(
        result,
        SlashResult::SetPermissionMode(mew_hooks::PermissionMode::Auto)
    ));
}

#[test]
fn test_permissions_slash_with_auto_plus_arg() {
    let app = App::new();
    let result = app.handle_slash("/permissions auto_plus");
    assert!(matches!(
        result,
        SlashResult::SetPermissionMode(mew_hooks::PermissionMode::AutoPlus)
    ));
}

#[test]
fn test_permission_mode_picker_has_five_items() {
    let mut app = App::new();
    app.open_permission_mode_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.items.len(), 5, "picker should show all five modes");
    let ids: Vec<&str> = picker.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["standard", "permissive", "auto", "auto_plus", "dangerous",],
        "modes ordered from most-restrictive to least"
    );
}

#[test]
fn test_permission_mode_picker_preselects_autoplus() {
    let mut app = App::new();
    app.permission_mode = mew_hooks::PermissionMode::AutoPlus;
    app.open_permission_mode_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(
        picker.selected, 3,
        "AutoPlus should pre-select index 3 (between Auto and Dangerous!)"
    );
    let autoplus = picker.items.iter().find(|i| i.id == "auto_plus").unwrap();
    assert!(
        autoplus.label.contains("● active"),
        "active marker on Auto+ row: {:?}",
        autoplus.label
    );
}

#[test]
fn test_permission_mode_picker_preselects_permissive() {
    let mut app = App::new();
    app.permission_mode = mew_hooks::PermissionMode::Permissive;
    app.open_permission_mode_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(
        picker.selected, 1,
        "Permissive should pre-select index 1 (middle item)"
    );
    let permissive = picker.items.iter().find(|i| i.id == "permissive").unwrap();
    assert!(
        permissive.label.contains("● active"),
        "active marker on Permissive row: {:?}",
        permissive.label
    );
}

#[test]
fn test_permissions_slash_with_unknown_arg_errors() {
    let app = App::new();
    let result = app.handle_slash("/permissions banana");
    assert!(matches!(result, SlashResult::Message(_)));
}

#[test]
fn test_permission_mode_picker_marks_active_mode() {
    let mut app = App::new();
    app.permission_mode = mew_hooks::PermissionMode::Dangerous;
    app.open_permission_mode_picker();
    let picker = app.picker.as_ref().expect("picker opened");
    assert_eq!(picker.kind, "permission_mode");
    let dangerous = picker
        .items
        .iter()
        .find(|i| i.id == "dangerous")
        .expect("dangerous item");
    assert!(
        dangerous.label.contains("● active"),
        "active mode should be marked: {:?}",
        dangerous.label
    );
    let standard = picker.items.iter().find(|i| i.id == "standard").unwrap();
    assert!(!standard.label.contains("● active"));
}

#[test]
fn test_permission_mode_picker_preselects_active() {
    let mut app = App::new();
    app.permission_mode = mew_hooks::PermissionMode::Dangerous;
    app.open_permission_mode_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(
        picker.selected, 4,
        "Dangerous index should be 4 (fifth item in slider with Auto and Auto+)"
    );
}

#[test]
fn test_all_slash_commands_includes_dynamic() {
    let mut app = App::new();
    app.add_dynamic_slash_commands(vec![SlashCommand {
        name: "/buddy".into(),
        description: "pet companion".into(),
    }]);
    let all = app.all_slash_commands();
    let names: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"/buddy"));
    assert!(names.contains(&"/help"));
}

#[test]
fn test_all_slash_commands_no_dynamic_still_has_builtins() {
    let app = App::new();
    let all = app.all_slash_commands();
    let builtins = App::builtin_slash_commands();
    assert_eq!(all.len(), builtins.len());
}

#[test]
fn test_handle_slash_routes_dynamic_command() {
    let mut app = App::new();
    app.add_dynamic_slash_commands(vec![SlashCommand {
        name: "/buddy".into(),
        description: "pet companion".into(),
    }]);
    let result = app.handle_slash("/buddy pet");
    match result {
        SlashResult::PluginCommand { name, args } => {
            assert_eq!(name, "/buddy");
            assert_eq!(args, "pet");
        }
        _ => panic!("expected PluginCommand, got {:?}", result),
    }
}

#[test]
fn test_handle_slash_unknown_dynamic_command_continues() {
    let mut app = App::new();
    app.add_dynamic_slash_commands(vec![SlashCommand {
        name: "/buddy".into(),
        description: "pet companion".into(),
    }]);
    let result = app.handle_slash("/nonexistent");
    assert!(matches!(result, SlashResult::Continue));
}

#[test]
fn test_handle_slash_dynamic_command_without_args() {
    let mut app = App::new();
    app.add_dynamic_slash_commands(vec![SlashCommand {
        name: "/stats".into(),
        description: "show stats".into(),
    }]);
    let result = app.handle_slash("/stats");
    match result {
        SlashResult::PluginCommand { name, args } => {
            assert_eq!(name, "/stats");
            assert_eq!(args, "");
        }
        _ => panic!("expected PluginCommand"),
    }
}

#[test]
fn test_add_dynamic_slash_commands_accumulates() {
    let mut app = App::new();
    app.add_dynamic_slash_commands(vec![SlashCommand {
        name: "/foo".into(),
        description: "first".into(),
    }]);
    app.add_dynamic_slash_commands(vec![SlashCommand {
        name: "/bar".into(),
        description: "second".into(),
    }]);
    let all = app.all_slash_commands();
    let names: Vec<&str> = all.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"/foo"));
    assert!(names.contains(&"/bar"));
}

#[test]
fn test_filtered_slash_commands_includes_dynamic() {
    let mut app = App::new();
    app.add_dynamic_slash_commands(vec![SlashCommand {
        name: "/buddy".into(),
        description: "pet companion".into(),
    }]);
    app.input = "/bud".to_string();
    let filtered = app.filtered_slash_commands();
    assert!(!filtered.is_empty());
    assert!(filtered.iter().any(|c| c.name == "/buddy"));
}

#[test]
fn test_filtered_slash_commands_no_match_returns_empty() {
    let app = App::new();
    // Set input to a prefix that matches nothing
    let mut app = app;
    app.input = "/zzz".to_string();
    let filtered = app.filtered_slash_commands();
    assert!(filtered.is_empty(), "no commands should match /zzz");
}

#[test]
fn test_filtered_slash_commands_non_slash_no_results() {
    let mut app = App::new();
    app.input = "hello".to_string();
    let filtered = app.filtered_slash_commands();
    assert!(filtered.is_empty(), "non-slash input returns empty");
}

#[test]
fn test_dynamic_slash_commands_uses_all_slash_for_autocomplete() {
    let mut app = App::new();
    app.add_dynamic_slash_commands(vec![
        SlashCommand {
            name: "/buddy".into(),
            description: "buddy".into(),
        },
        SlashCommand {
            name: "/stats".into(),
            description: "stats".into(),
        },
    ]);
    app.input = "/bu".to_string();
    let filtered = app.filtered_slash_commands();
    assert!(!filtered.is_empty());
    let names: Vec<&str> = filtered.iter().map(|c| c.name.as_str()).collect();
    assert!(
        !names.contains(&"/stats"),
        "/stats should not match /bu prefix"
    );
}

#[test]
fn test_subagent_status_event_stores_progress() {
    use mew_agent::AgentEvent;
    let mut app = App::new();

    // Subagent starts.
    app.handle_agent_event(AgentEvent::SubagentStart {
        parent_call_id: "task-1".into(),
        name: "researcher".into(),
        child_session_id: "child-1".into(),
        display_name: Some("Curie".into()),
    });
    assert_eq!(app.subagents.len(), 1);
    assert_eq!(app.subagents[0].display_name.as_deref(), Some("Curie"));
    assert!(app.subagents[0].last_progress.is_none());

    // Subagent reports its first status.
    app.handle_agent_event(AgentEvent::SubagentStatus {
        parent_call_id: "task-1".into(),
        tool_name: "progress_update".into(),
        message: "scanning the repo".into(),
    });
    assert_eq!(
        app.subagents[0].last_progress.as_deref(),
        Some("scanning the repo")
    );

    // A second status replaces the first.
    app.handle_agent_event(AgentEvent::SubagentStatus {
        parent_call_id: "task-1".into(),
        tool_name: "progress_update".into(),
        message: "writing the report".into(),
    });
    assert_eq!(
        app.subagents[0].last_progress.as_deref(),
        Some("writing the report")
    );

    // A status for an unknown subagent is ignored.
    app.handle_agent_event(AgentEvent::SubagentStatus {
        parent_call_id: "no-such-task".into(),
        tool_name: "progress_update".into(),
        message: "ignored".into(),
    });
    assert_eq!(
        app.subagents[0].last_progress.as_deref(),
        Some("writing the report")
    );
}

#[test]
fn test_subagent_start_without_display_name_falls_back() {
    use mew_agent::AgentEvent;
    let mut app = App::new();

    // Older callers (or callers that opt out) may not set a
    // display_name. The state should still record the entry, with
    // display_name == None, and the sidebar's "fall back to def
    // name" path takes over.
    app.handle_agent_event(AgentEvent::SubagentStart {
        parent_call_id: "task-1".into(),
        name: "researcher".into(),
        child_session_id: "child-1".into(),
        display_name: None,
    });
    assert_eq!(app.subagents.len(), 1);
    assert_eq!(app.subagents[0].name, "researcher");
    assert!(app.subagents[0].display_name.is_none());
}

#[test]
fn test_subagent_end_records_finished_at() {
    use mew_agent::AgentEvent;
    let mut app = App::new();
    app.handle_agent_event(AgentEvent::SubagentStart {
        parent_call_id: "task-1".into(),
        name: "researcher".into(),
        child_session_id: "child-1".into(),
        display_name: Some("Curie".into()),
    });
    assert!(app.subagents[0].finished_at.is_none());

    app.handle_agent_event(AgentEvent::SubagentEnd {
        parent_call_id: "task-1".into(),
        child_session_id: "child-1".into(),
        outcome: mew_agent::SubagentOutcome::Completed,
        manifests: Vec::new(),
    });
    assert!(
        matches!(app.subagents[0].status, SubagentStatus::Completed),
        "expected Completed, got {:?}",
        app.subagents[0].status
    );
    assert!(
        app.subagents[0].finished_at.is_some(),
        "finished_at must be set when a run ends"
    );
}

#[test]
fn test_prune_sidebar_state_removes_expired_finished_subagents() {
    use mew_agent::AgentEvent;
    let mut app = App::new();
    // TTL 0: any finished subagent expires immediately; running ones stay.
    app.sidebar_finished_ttl = 0;

    app.handle_agent_event(AgentEvent::SubagentStart {
        parent_call_id: "running".into(),
        name: "researcher".into(),
        child_session_id: "c1".into(),
        display_name: None,
    });
    app.handle_agent_event(AgentEvent::SubagentStart {
        parent_call_id: "done".into(),
        name: "coder".into(),
        child_session_id: "c2".into(),
        display_name: None,
    });
    app.handle_agent_event(AgentEvent::SubagentEnd {
        parent_call_id: "done".into(),
        child_session_id: "c2".into(),
        outcome: mew_agent::SubagentOutcome::Completed,
        manifests: Vec::new(),
    });

    app.prune_sidebar_state();
    assert_eq!(app.subagents.len(), 1, "finished subagent should be pruned");
    assert_eq!(app.subagents[0].task_id, "running");

    // With a large TTL, a finished entry survives.
    app.sidebar_finished_ttl = 3600;
    app.handle_agent_event(AgentEvent::SubagentStart {
        parent_call_id: "done-2".into(),
        name: "coder".into(),
        child_session_id: "c3".into(),
        display_name: None,
    });
    app.handle_agent_event(AgentEvent::SubagentEnd {
        parent_call_id: "done-2".into(),
        child_session_id: "c3".into(),
        outcome: mew_agent::SubagentOutcome::Failed {
            reason: "boom".into(),
        },
        manifests: Vec::new(),
    });
    app.prune_sidebar_state();
    assert_eq!(
        app.subagents.len(),
        2,
        "recently finished entries stay within TTL"
    );
}

#[test]
fn test_done_todo_visibility_preserves_list_and_hides_done() {
    let mut app = App::new();
    app.todos = vec![
        mew_agent::Todo {
            id: 1,
            content: "in progress".into(),
            status: mew_agent::TodoStatus::InProgress,
            depends_on: Vec::new(),
        },
        mew_agent::Todo {
            id: 2,
            content: "finished".into(),
            status: mew_agent::TodoStatus::Done,
            depends_on: Vec::new(),
        },
    ];
    // Restore the complete task record, including completed work.
    app.handle_agent_event(AgentEvent::TodosUpdated {
        todos: app.todos.clone(),
    });

    // Completed work leaves the activity view immediately.
    app.sidebar_finished_ttl = 3600;
    assert!(!app.todo_visible(&app.todos[1]));

    // TTL 0: done todos hidden immediately, in-progress still visible.
    app.sidebar_finished_ttl = 0;
    assert!(!app.todo_visible(&app.todos[1]));
    assert!(app.todo_visible(&app.todos[0]));

    // Replaying the task record must not resurrect completed activity.
    app.prune_sidebar_state();
    app.handle_agent_event(AgentEvent::TodosUpdated {
        todos: app.todos.clone(),
    });
    assert!(!app.todo_visible(&app.todos[1]));
    assert_eq!(app.todos.len(), 2);
    let mut restarted = app.todos.clone();
    restarted[1].status = mew_agent::TodoStatus::InProgress;
    app.handle_agent_event(AgentEvent::TodosUpdated { todos: restarted });
    assert!(app.todo_visible(&app.todos[1]));
    app.handle_agent_event(AgentEvent::TodosUpdated { todos: vec![] });
    assert!(app.todos.is_empty());
}

#[test]
fn test_ask_user_event_stores_state_and_sets_mode() {
    use mew_agent::{AgentEvent, AskUserQuestion, QuestionOption};
    let mut app = App::new();
    let (tx, _rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    app.handle_agent_event(AgentEvent::AskUser {
        call_id: "c1".into(),
        questions: vec![
            AskUserQuestion {
                prompt: "which branch?".into(),
                options: vec![
                    QuestionOption {
                        label: "main".into(),
                        description: "production".into(),
                    },
                    QuestionOption {
                        label: "dev".into(),
                        description: "".into(),
                    },
                ],
            },
            AskUserQuestion {
                prompt: "confirm?".into(),
                options: vec![
                    QuestionOption {
                        label: "yes".into(),
                        description: "".into(),
                    },
                    QuestionOption {
                        label: "no".into(),
                        description: "".into(),
                    },
                ],
            },
        ],
        tx,
    });
    assert_eq!(app.mode, Mode::UserQuestion);
    let uq = app.user_question.as_ref().expect("question stored");
    assert_eq!(uq.questions.len(), 2);
    assert_eq!(uq.questions[0].prompt, "which branch?");
    assert_eq!(uq.questions[0].options[0].label, "main");
    assert!(uq.answers.iter().all(|a| a.is_empty()));
    assert_eq!(uq.page, 0);
    assert_eq!(uq.selected, 0);
    assert!(!uq.review);
}

#[test]
fn test_single_question_picks_option_and_submits() {
    use mew_agent::{AgentEvent, AskUserQuestion, QuestionOption};
    let mut app = App::new();
    let (tx, mut rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    app.handle_agent_event(AgentEvent::AskUser {
        call_id: "c1".into(),
        questions: vec![AskUserQuestion {
            prompt: "branch?".into(),
            options: vec![
                QuestionOption {
                    label: "main".into(),
                    description: "".into(),
                },
                QuestionOption {
                    label: "dev".into(),
                    description: "".into(),
                },
            ],
        }],
        tx,
    });
    // Move highlight to "dev" and confirm. Single question auto-submits.
    app.user_question_select_next();
    app.user_question_confirm();
    assert_eq!(app.mode, Mode::Normal);
    assert!(app.user_question.is_none());
    let answers = rx.try_recv().expect("answers sent");
    assert_eq!(answers, vec!["dev"]);
}

#[test]
fn test_goal_proposal_accept_registers_active_goal() {
    use mew_agent::{AgentEvent, GoalDecision};
    let mut app = App::new();
    let (tx, mut rx) = tokio::sync::oneshot::channel::<GoalDecision>();
    app.handle_agent_event(AgentEvent::GoalProposed {
        call_id: "c1".into(),
        objective: "ship 0.1.3".into(),
        tx,
    });
    assert_eq!(app.mode, Mode::GoalProposal);
    app.goal_proposal_confirm(); // selected = 0 = accept
    assert_eq!(app.mode, Mode::Normal);
    assert!(matches!(rx.try_recv(), Ok(GoalDecision::Accepted)));
    let goal = app.active_goal.as_ref().expect("goal registered");
    assert_eq!(goal.objective, "ship 0.1.3");
    assert_eq!(goal.status, mew_agent::GoalStatus::Active);

    // Rejecting does not clobber the registered goal.
    let (tx, mut rx) = tokio::sync::oneshot::channel::<GoalDecision>();
    app.handle_agent_event(AgentEvent::GoalProposed {
        call_id: "c2".into(),
        objective: "no thanks".into(),
        tx,
    });
    app.goal_proposal_toggle();
    app.goal_proposal_confirm(); // selected = 1 = reject
    assert!(matches!(rx.try_recv(), Ok(GoalDecision::Rejected)));
    assert_eq!(
        app.active_goal.as_ref().map(|g| g.objective.as_str()),
        Some("ship 0.1.3")
    );
}

#[test]
fn test_multi_question_goes_to_review_before_submit() {
    use mew_agent::{AgentEvent, AskUserQuestion, QuestionOption};
    let mut app = App::new();
    let (tx, mut rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    app.handle_agent_event(AgentEvent::AskUser {
        call_id: "c1".into(),
        questions: vec![
            AskUserQuestion {
                prompt: "branch?".into(),
                options: vec![
                    QuestionOption {
                        label: "main".into(),
                        description: "".into(),
                    },
                    QuestionOption {
                        label: "dev".into(),
                        description: "".into(),
                    },
                ],
            },
            AskUserQuestion {
                prompt: "scope?".into(),
                options: vec![
                    QuestionOption {
                        label: "minimal".into(),
                        description: "".into(),
                    },
                    QuestionOption {
                        label: "wide".into(),
                        description: "".into(),
                    },
                ],
            },
        ],
        tx,
    });
    // First question: pick "dev" (next from 0), confirm.
    app.user_question_select_next();
    app.user_question_confirm();
    let uq = app.user_question.as_ref().expect("still active");
    assert_eq!(uq.page, 1);
    assert_eq!(uq.selected, 0);
    assert!(!uq.review);
    // Second question: pick "wide" (next twice), confirm. Multi-question
    // should now go to the review page rather than submit.
    app.user_question_select_next();
    app.user_question_confirm();
    let uq = app.user_question.as_ref().expect("still active");
    assert!(uq.review, "should be on the review page");
    assert_eq!(uq.review_selected, 0);
    assert_eq!(uq.answers, vec!["dev", "wide"]);
    assert!(rx.try_recv().is_err(), "should not have submitted yet");
    // Confirm Submit on the review page.
    app.user_question_confirm();
    assert_eq!(app.mode, Mode::Normal);
    let answers = rx.try_recv().expect("answers sent");
    assert_eq!(answers, vec!["dev", "wide"]);
}

#[test]
fn test_freeform_text_commits_via_typing() {
    use mew_agent::{AgentEvent, AskUserQuestion, QuestionOption};
    let mut app = App::new();
    let (tx, mut rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    app.handle_agent_event(AgentEvent::AskUser {
        call_id: "c1".into(),
        questions: vec![AskUserQuestion {
            prompt: "branch?".into(),
            options: vec![
                QuestionOption {
                    label: "main".into(),
                    description: "".into(),
                },
                QuestionOption {
                    label: "dev".into(),
                    description: "".into(),
                },
            ],
        }],
        tx,
    });
    // Two options + freeform = 3 rows. Jump to row 3.
    app.user_question_jump(3);
    app.user_question_type_char('f');
    app.user_question_type_char('o');
    app.user_question_type_char('o');
    app.user_question_backspace();
    app.user_question_confirm();
    let answers = rx.try_recv().expect("answers sent");
    assert_eq!(answers, vec!["fo"]);
}

#[test]
fn test_freeform_does_not_advance_with_empty_text() {
    use mew_agent::{AgentEvent, AskUserQuestion, QuestionOption};
    let mut app = App::new();
    let (tx, _rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    app.handle_agent_event(AgentEvent::AskUser {
        call_id: "c1".into(),
        questions: vec![AskUserQuestion {
            prompt: "branch?".into(),
            options: vec![
                QuestionOption {
                    label: "main".into(),
                    description: "".into(),
                },
                QuestionOption {
                    label: "dev".into(),
                    description: "".into(),
                },
            ],
        }],
        tx,
    });
    app.user_question_jump(3);
    app.user_question_confirm();
    // Should still be on the same page; nothing sent.
    let uq = app.user_question.as_ref().expect("still active");
    assert_eq!(uq.page, 0);
    assert_eq!(uq.selected, 2);
}

#[test]
fn test_review_cancel_drops_state() {
    use mew_agent::{AgentEvent, AskUserQuestion, QuestionOption};
    let mut app = App::new();
    let (tx, mut rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    app.handle_agent_event(AgentEvent::AskUser {
        call_id: "c1".into(),
        questions: vec![
            AskUserQuestion {
                prompt: "a".into(),
                options: vec![
                    QuestionOption {
                        label: "x".into(),
                        description: "".into(),
                    },
                    QuestionOption {
                        label: "y".into(),
                        description: "".into(),
                    },
                ],
            },
            AskUserQuestion {
                prompt: "b".into(),
                options: vec![
                    QuestionOption {
                        label: "x".into(),
                        description: "".into(),
                    },
                    QuestionOption {
                        label: "y".into(),
                        description: "".into(),
                    },
                ],
            },
        ],
        tx,
    });
    app.user_question_confirm();
    app.user_question_confirm();
    // Now on the review page. Move to Cancel and confirm.
    app.user_question_review_next();
    app.user_question_confirm();
    assert_eq!(app.mode, Mode::Normal);
    assert!(app.user_question.is_none());
    assert!(rx.try_recv().is_err());
}

#[test]
fn test_typing_only_affects_freeform_row() {
    use mew_agent::{AgentEvent, AskUserQuestion, QuestionOption};
    let mut app = App::new();
    let (tx, _rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    app.handle_agent_event(AgentEvent::AskUser {
        call_id: "c1".into(),
        questions: vec![AskUserQuestion {
            prompt: "branch?".into(),
            options: vec![
                QuestionOption {
                    label: "main".into(),
                    description: "".into(),
                },
                QuestionOption {
                    label: "dev".into(),
                    description: "".into(),
                },
            ],
        }],
        tx,
    });
    // With the first option highlighted, typing should be a no-op.
    app.user_question_type_char('z');
    let uq = app.user_question.as_ref().unwrap();
    assert!(uq.freeform_text.is_empty());
}

#[test]
fn test_cancel_user_question_drops_without_sending() {
    use mew_agent::{AgentEvent, AskUserQuestion, QuestionOption};
    let mut app = App::new();
    let (tx, mut rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    app.handle_agent_event(AgentEvent::AskUser {
        call_id: "c1".into(),
        questions: vec![AskUserQuestion {
            prompt: "q".into(),
            options: vec![
                QuestionOption {
                    label: "a".into(),
                    description: "".into(),
                },
                QuestionOption {
                    label: "b".into(),
                    description: "".into(),
                },
            ],
        }],
        tx,
    });
    assert_eq!(app.mode, Mode::UserQuestion);
    app.cancel_user_question();
    assert_eq!(app.mode, Mode::Normal);
    assert!(app.user_question.is_none());
    // Sender was dropped without sending → the receiver sees a disconnect,
    // which the agent handler turns into a "cancelled" tool result.
    assert!(rx.try_recv().is_err());
}

#[test]
fn test_todos_updated_event_stores_snapshot() {
    use mew_agent::{AgentEvent, Todo, TodoStatus};
    let mut app = App::new();
    assert!(app.todos.is_empty());
    app.handle_agent_event(AgentEvent::TodosUpdated {
        todos: vec![
            Todo {
                id: 1,
                content: "write tests".into(),
                status: TodoStatus::Done,
                depends_on: vec![],
            },
            Todo {
                id: 2,
                content: "ship".into(),
                status: TodoStatus::InProgress,
                depends_on: vec![1],
            },
        ],
    });
    assert_eq!(app.todos.len(), 2);
    assert_eq!(app.todos[0].id, 1);
    assert_eq!(app.todos[1].status, TodoStatus::InProgress);
}

#[test]
fn test_insert_mention_replaces_trigger_at() {
    // The '@' that opens the picker is already in the input; the picked
    // mention carries its own '@'. Without replacement you get '@@path'.
    let mut app = App::new();
    app.input = "@".to_string();
    app.cursor = 1;
    app.insert_mention("@src/main.rs");
    assert_eq!(app.input, "@src/main.rs");
    assert_eq!(app.cursor, "@src/main.rs".len());

    // Mid-sentence: the trigger '@' is still the last char when picked.
    app.input = "see @".to_string();
    app.cursor = app.input.len();
    app.insert_mention("@lib.rs ");
    assert_eq!(app.input, "see @lib.rs ");
}

#[test]
fn test_at_picker_includes_skills() {
    let mut app = App::new();
    app.skill_catalog = vec![
        mew_skills::Skill {
            name: "clarify".into(),
            description: "Improve UX copy".into(),
            body: "body".into(),
            path: std::path::PathBuf::from("(test)"),
            template: false,
        },
        mew_skills::Skill {
            name: "polish".into(),
            description: "Final polish".into(),
            body: "body".into(),
            path: std::path::PathBuf::from("(test)"),
            template: false,
        },
    ];

    app.open_at_picker();
    let picker = app.picker.as_ref().expect("picker should be open");
    assert_eq!(picker.kind, "at");
    assert!(picker.items.iter().any(|i| i.label == "@skill:clarify"));
    assert!(picker.items.iter().any(|i| i.label == "@skill:polish"));
}

#[test]
fn test_at_picker_renders_single_line_entries() {
    // The inline `@`-mention list reuses the slash autocomplete component, so
    // each entry stays on one line. A long description is clipped by the
    // terminal width rather than wrapped onto extra rows.
    let mut h = crate::harness::Harness::new(80, 24);
    open_test_picker(
        &mut h.app,
        "at",
        vec![PickerItem {
            id: "clarify".into(),
            label: "@skill:clarify".into(),
            description:
                "Improve unclear UX copy, error messages, microcopy, labels, and instructions to make interfaces easier to understand"
                    .into(),
            ..Default::default()
        }],
    );
    let rendered = h.render();
    let label_rows = rendered
        .lines()
        .filter(|l| l.contains("@skill:clarify"))
        .count();
    assert_eq!(
        label_rows, 1,
        "entry should render on a single row:\n{rendered}"
    );
}

#[test]
fn test_at_picker_includes_models() {
    let mut app = App::new();
    app.models = vec![
        ("openai/gpt-4o".into(), "GPT-4o".into()),
        (
            "anthropic/claude-3-5-sonnet".into(),
            "Claude 3.5 Sonnet".into(),
        ),
    ];

    app.open_at_picker();
    let picker = app.picker.as_ref().expect("picker should be open");
    assert_eq!(picker.kind, "at");
    assert!(picker
        .items
        .iter()
        .any(|i| i.label == "@model:openai/gpt-4o"));
}

#[test]
fn test_at_picker_includes_subagents() {
    let mut app = App::new();
    app.subagent_catalog = vec![mew_subagents::SubagentDef {
        name: "researcher".into(),
        description: "Investigate research questions".into(),
        model: None,
        tools: None,
        max_turns: None,
        max_duration_secs: None,
        body: "body".into(),
        path: std::path::PathBuf::from("(test)"),
        template: false,
        can_spawn: false,
        output_schema: None,
    }];

    app.open_at_picker();
    let picker = app.picker.as_ref().expect("picker should be open");
    assert_eq!(picker.kind, "at");
    assert!(picker
        .items
        .iter()
        .any(|i| i.label == "@subagent:researcher"));
}

#[test]
fn test_at_picker_filter_matches_namespace_value() {
    // A namespace prefix in the query narrows to that namespace and matches
    // the text after the prefix, rather than requiring the literal prefix to
    // appear in the item label.
    let mut app = App::new();
    app.models = vec![("openai/gpt-4o".into(), "GPT-4o".into())];
    app.skill_catalog = vec![mew_skills::Skill {
        name: "gpt-writer".into(),
        description: "Writes with GPT".into(),
        body: "body".into(),
        path: std::path::PathBuf::from("(test)"),
        template: false,
    }];

    app.open_at_picker();
    app.input = "@model:gpt".to_string();
    app.cursor = app.input.len();
    app.sync_at_picker();

    let labels: Vec<&str> = app
        .picker
        .as_ref()
        .unwrap()
        .items
        .iter()
        .map(|i| i.label.as_str())
        .collect();
    assert!(labels.contains(&"@model:openai/gpt-4o"));
    assert!(
        !labels.contains(&"@skill:gpt-writer"),
        "skill items must not match a model: prefix"
    );
}

#[test]
fn test_insert_namespace_mention() {
    let mut app = App::new();
    // Input ends with `@` (the trigger that opened the picker).
    app.input = "@".to_string();
    app.cursor = 1;
    app.insert_namespace_mention("model", "openai/gpt-4o");
    assert_eq!(app.input, "@model:openai/gpt-4o ");

    app.input = "@".to_string();
    app.cursor = 1;
    app.insert_namespace_mention("subagent", "researcher");
    assert_eq!(app.input, "@subagent:researcher ");
}

#[test]
fn test_insert_mention_replaces_partial_token() {
    // With the inline picker the user keeps typing in the chat input, so the
    // selected mention replaces the whole `@...` token, not just the `@`.
    let mut app = App::new();
    app.input = "@skill:cla".to_string();
    app.cursor = app.input.len();
    app.insert_namespace_mention("skill", "clarify");
    assert_eq!(app.input, "@skill:clarify ");
    assert_eq!(app.cursor, app.input.len());

    app.input = "see @sr".to_string();
    app.cursor = app.input.len();
    app.insert_mention("@src/main.rs");
    assert_eq!(app.input, "see @src/main.rs");
    assert_eq!(app.cursor, app.input.len());
}

#[test]
fn test_sync_at_picker_filters_skill_reference() {
    let mut app = App::new();
    app.skill_catalog = vec![mew_skills::Skill {
        name: "clarify".into(),
        description: "Improve UX copy".into(),
        body: "body".into(),
        path: std::path::PathBuf::from("(test)"),
        template: false,
    }];

    // The user typed `@skill:cla` in the chat input; the unified picker
    // filters the same catalog by the full token after the `@`.
    app.input = "@skill:cla".to_string();
    app.cursor = app.input.len();
    app.open_at_picker();
    app.sync_at_picker();

    let picker = app.picker.as_ref().expect("picker should be open");
    assert_eq!(picker.kind, "at");
    assert_eq!(picker.filter, "skill:cla");
    assert!(picker
        .filtered()
        .iter()
        .any(|i| i.label == "@skill:clarify"));
}

#[test]
fn test_sync_at_picker_plain_at_filters_path() {
    let mut app = App::new();
    app.skill_catalog = vec![mew_skills::Skill {
        name: "clarify".into(),
        description: "Improve UX copy".into(),
        body: "body".into(),
        path: std::path::PathBuf::from("(test)"),
        template: false,
    }];

    // `@skill` (no colon) is a plain path prefix, not the `skill:` namespace;
    // the picker stays a single unified list and just filters on `skill`.
    app.input = "@skill".to_string();
    app.cursor = app.input.len();
    app.open_at_picker();
    app.sync_at_picker();

    let picker = app.picker.as_ref().expect("picker should be open");
    assert_eq!(picker.kind, "at");
    assert_eq!(picker.filter, "skill");
}

#[test]
fn test_sync_at_picker_closes_when_at_removed() {
    let mut app = App::new();
    app.input = "hello".to_string();
    app.cursor = app.input.len();
    app.open_at_picker();
    app.sync_at_picker();

    assert!(
        app.picker.is_none(),
        "picker should close without a `@` token"
    );
    assert_eq!(app.mode, Mode::Normal);
}

#[test]
fn test_at_picker_uses_slash_style_component() {
    // The `@`-mention list reuses the slash-command autocomplete component:
    // each entry renders name and description on a single row, inline, rather
    // than as a two-line popup entry.
    let mut h = crate::harness::Harness::new(80, 24);
    open_test_picker(
        &mut h.app,
        "at",
        vec![PickerItem {
            id: "clarify".into(),
            label: "@skill:clarify".into(),
            description: "Improve UX copy".into(),
            ..Default::default()
        }],
    );
    let rendered = h.render();

    let row = rendered
        .lines()
        .find(|r| r.contains("@skill:clarify"))
        .expect("item label must render");
    assert!(
        row.contains("Improve UX copy"),
        "label and description should share a row: {row}"
    );
}

#[test]
fn test_command_palette_stays_centered() {
    // The command palette (Ctrl+K) should remain a centered popup, not an
    // inline autocomplete. Only the `@`-mention picker renders inline.
    let mut h = crate::harness::Harness::new(80, 24);
    h.app.open_command_palette();
    let rendered = h.render();

    let rows: Vec<&str> = rendered.lines().collect();
    let item_row = rows
        .iter()
        .position(|r| r.contains("Switch Model") || r.contains("Settings"))
        .expect("command palette items must render");
    // The palette should NOT be in the bottom half: it should sit closer
    // to the middle of the screen.
    assert!(
        item_row < rows.len() / 2,
        "command palette should stay centered, got row {item_row}"
    );
}

#[test]
fn test_input_visual_line_count_no_wrap() {
    let mut app = App::new();
    app.input = "short\nlines".to_string();
    assert_eq!(app.input_visual_line_count(80), 2);
}

#[test]
fn test_input_visual_line_count_wraps_long_line() {
    let mut app = App::new();
    app.input = "a".repeat(25);
    // 25 chars at width 10 -> ceil(25/10) = 3 rows
    assert_eq!(app.input_visual_line_count(10), 3);
}

#[test]
fn test_input_visual_line_count_empty_line_counts_as_one() {
    let mut app = App::new();
    app.input = "short\n\n".to_string() + &"a".repeat(25);
    // 1 + 1 + 3 = 5 rows at width 10
    assert_eq!(app.input_visual_line_count(10), 5);
}

#[test]
fn test_cursor_visual_row_col_no_wrap() {
    let mut app = App::new();
    app.input = "hello\nworld".to_string();
    app.cursor = 8; // byte 8 is 'r' in "world" -> line 1, col 2
    assert_eq!(app.cursor_visual_row_col(80), (1, 2));
}

#[test]
fn test_cursor_visual_row_col_wraps() {
    let mut app = App::new();
    app.input = "a".repeat(25);
    app.cursor = 22; // char 22, which is on visual row 2 (chars 20-29), col 2
    assert_eq!(app.cursor_visual_row_col(10), (2, 2));
}

#[test]
fn test_visual_to_byte_offset_first_row() {
    let mut app = App::new();
    app.input = "hello world".to_string();
    // visual row 0, visual col 6 -> byte offset 6 (the 'w')
    assert_eq!(app.visual_to_byte_offset(0, 6, 80), 6);
}

#[test]
fn test_visual_to_byte_offset_wrapped_row() {
    let mut app = App::new();
    app.input = "a".repeat(25);
    // visual row 1, visual col 5 -> char 15 -> byte 15
    assert_eq!(app.visual_to_byte_offset(1, 5, 10), 15);
}

#[test]
fn test_visual_to_byte_offset_past_end() {
    let mut app = App::new();
    app.input = "hi".to_string();
    // visual row 5 is past the end -> return input.len()
    assert_eq!(app.visual_to_byte_offset(5, 0, 80), 2);
}

#[test]
fn test_persona_slash_command_with_name_returns_confirm() {
    let mut app = App::new();
    app.personas = vec![("researcher".into(), "read-only".into())];
    let result = app.handle_slash("/persona researcher");
    // Real switches go through the confirm modal so the user sees
    // the model/toolset diff before applying.
    assert!(matches!(
        result,
        crate::app::SlashResult::PersonaSwitchConfirm(ref n) if n == "researcher"
    ));
}

#[test]
fn test_persona_slash_command_default_returns_direct_clear() {
    let app = App::new();
    // "default" / "none" bypass the confirm modal — they're idempotent.
    let result = app.handle_slash("/persona default");
    assert!(matches!(result, crate::app::SlashResult::SwitchPersona(ref n) if n == "default"));
}

#[test]
fn test_persona_slash_command_same_as_active_returns_message() {
    let mut app = App::new();
    app.personas = vec![("researcher".into(), "read-only".into())];
    app.active_persona = Some("researcher".into());
    let result = app.handle_slash("/persona researcher");
    // Switching to the active persona is a no-op; the slash handler
    // returns an info message rather than opening the confirm modal.
    assert!(matches!(result, crate::app::SlashResult::Message(_)));
}

#[test]
fn test_persona_slash_command_no_arg_lists() {
    let mut app = App::new();
    app.personas = vec![
        ("researcher".into(), "read-only".into()),
        ("executor".into(), "writes code".into()),
    ];
    app.active_persona = Some("researcher".into());
    let result = app.handle_slash("/persona");
    assert!(matches!(result, SlashResult::OpenPersonaPicker));
    // Verify the picker is populated.
    app.open_persona_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.kind, "persona");
    assert_eq!(picker.items.len(), 2);
    assert!(picker.items[0].label.contains("researcher"));
    assert!(picker.items[0].label.contains("active"));
}

#[test]
fn test_persona_slash_command_empty_personas() {
    let mut app = App::new();
    let result = app.handle_slash("/persona");
    assert!(matches!(result, SlashResult::OpenPersonaPicker));
    // Empty personas → empty picker (not an error message).
    app.open_persona_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.kind, "persona");
    assert!(picker.items.is_empty());
}

#[test]
fn test_rewind_slash_command_returns_rewind() {
    let app = App::new();
    let result = app.handle_slash("/rewind 2");
    assert!(matches!(result, SlashResult::Rewind(2)));
}

#[test]
fn test_rewind_slash_command_invalid_arg() {
    let app = App::new();
    let result = app.handle_slash("/rewind abc");
    match result {
        SlashResult::Message(msg) => assert!(msg.contains("usage")),
        _ => panic!("expected Message"),
    }
}

#[test]
fn test_rewind_slash_command_no_arg_lists() {
    let mut app = App::new();
    // Add a message so the picker isn't empty.
    let msg = mew_message::Message {
        id: ulid::Ulid::new(),
        session_id: ulid::Ulid::new(),
        role: mew_message::Role::User,
        parts: vec![mew_message::Part::Text(mew_message::TextPart {
            base: mew_message::PartBase {
                id: ulid::Ulid::new(),
                message_id: ulid::Ulid::new(),
                session_id: ulid::Ulid::new(),
            },
            text: "hello world".into(),
            synthetic: false,
        })],
        time: mew_message::Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    };
    app.messages.push(msg);
    let result = app.handle_slash("/rewind");
    assert!(matches!(result, SlashResult::OpenRewindPicker));
    // Verify the picker is populated.
    app.open_rewind_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.kind, "rewind");
    assert_eq!(picker.items.len(), 1);
    assert!(picker.items[0].label.contains("hello world"));
}

#[test]
fn test_rewind_slash_empty_messages() {
    let mut app = App::new();
    let result = app.handle_slash("/rewind");
    assert!(matches!(result, SlashResult::OpenRewindPicker));
    // Empty messages → empty picker.
    app.open_rewind_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.kind, "rewind");
    assert!(picker.items.is_empty());
}

#[test]
fn test_rewind_to_truncates_messages() {
    let mut app = App::new();
    for i in 0..5 {
        let id = ulid::Ulid::new();
        let part_id = ulid::Ulid::new();
        let msg = mew_message::Message {
            id,
            session_id: ulid::Ulid::new(),
            role: mew_message::Role::User,
            parts: vec![mew_message::Part::Text(mew_message::TextPart {
                base: mew_message::PartBase {
                    id: part_id,
                    message_id: id,
                    session_id: ulid::Ulid::new(),
                },
                text: format!("msg {}", i),
                synthetic: false,
            })],
            time: mew_message::Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        };
        app.messages.push(msg);
        app.rendered_md_cache.insert(
            part_id,
            (
                80,
                format!("msg {}", i),
                std::rc::Rc::new(ratatui_mdstream::RenderedLines::default()),
            ),
        );
    }
    assert_eq!(app.messages.len(), 5);
    assert_eq!(app.rendered_md_cache.len(), 5);

    app.rewind_to(2);
    assert_eq!(app.messages.len(), 2);
    assert_eq!(app.rendered_md_cache.len(), 2);
}

#[test]
fn test_rewind_to_noop_when_n_too_large() {
    let mut app = App::new();
    app.messages.push(mew_message::Message {
        id: ulid::Ulid::new(),
        session_id: ulid::Ulid::new(),
        role: mew_message::Role::User,
        parts: vec![],
        time: mew_message::Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    });
    app.rewind_to(10);
    assert_eq!(app.messages.len(), 1);
}

#[test]
fn test_undo_redo_basic() {
    let mut app = App::new();
    assert!(app.input.is_empty());

    // Type "hello" — coalesces into one undo entry.
    app.insert_char('h');
    app.insert_char('e');
    app.insert_char('l');
    app.insert_char('l');
    app.insert_char('o');
    assert_eq!(app.input, "hello");

    // Undo restores to empty (coalesced entry).
    app.undo();
    assert_eq!(app.input, "");
    assert!(app.undo_history.undo_is_empty());

    // Redo restores "hello".
    app.redo();
    assert_eq!(app.input, "hello");
}

#[test]
fn test_undo_after_backspace() {
    let mut app = App::new();
    app.insert_char('a');
    app.insert_char('b');
    // Wait past the coalesce window so backspace is its own entry.
    std::thread::sleep(std::time::Duration::from_millis(600));
    app.backspace(); // removes 'b'
    assert_eq!(app.input, "a");

    app.undo();
    assert_eq!(app.input, "ab");
}

#[test]
fn test_redo_cleared_on_new_edit() {
    let mut app = App::new();
    app.insert_char('x');
    std::thread::sleep(std::time::Duration::from_millis(600));
    app.insert_char('y');
    app.undo();
    app.undo();
    assert_eq!(app.input, "");
    assert!(!app.undo_history.redo_is_empty());

    // New edit clears redo stack.
    app.insert_char('z');
    assert!(app.undo_history.redo_is_empty());
    assert_eq!(app.input, "z");
}

#[test]
fn test_undo_paste_single_entry() {
    let mut app = App::new();
    // Simulate a paste by pushing undo once then inserting multiple chars.
    app.push_undo();
    for c in "pasted".chars() {
        app.input.insert(app.cursor, c);
        app.cursor += c.len_utf8();
    }
    assert_eq!(app.input, "pasted");
    assert_eq!(app.undo_history.undo_len(), 1); // single entry, not 6

    app.undo();
    assert_eq!(app.input, "");
}

#[test]
fn test_toast_queue_pushes_and_expires() {
    let mut app = App::new();
    assert!(app.toasts.is_empty());

    app.set_alert("copied 42 chars");
    assert_eq!(app.toasts.len(), 1);
    assert_eq!(app.toasts[0].0, "copied 42 chars");

    app.set_alert("model switched");
    assert_eq!(app.toasts.len(), 2);

    app.set_alert("third toast");
    app.set_alert("fourth toast");
    // Cap at 3 visible.
    assert_eq!(app.toasts.len(), 3);
    assert_eq!(app.toasts[0].0, "model switched"); // oldest dropped

    // Expiry: simulate passage of time by manually setting old timestamps.
    let old = Instant::now() - Duration::from_secs(5);
    for toast in &mut app.toasts {
        toast.1 = old;
    }
    app.clear_expired_alerts();
    assert!(app.toasts.is_empty());
}

#[test]
fn test_history_search_finds_matches() {
    let mut app = App::new();
    app.history.push("cargo build".into());
    app.history.push("cargo test".into());
    app.history.push("git status".into());

    app.start_history_search();
    assert_eq!(app.mode, Mode::HistorySearch);

    // Search for "cargo" → 2 matches (newest first).
    for c in "cargo".chars() {
        app.history_search_query.push(c);
    }
    app.history_search_index = Some(0);
    let matches = app.history_search_matches();
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0], "cargo test"); // newest first

    // Current match should be "cargo test".
    assert_eq!(
        app.history_search_current_match(),
        Some("cargo test".to_string())
    );

    // Confirm: input should be set to the match.
    app.history_search_confirm();
    assert_eq!(app.mode, Mode::Normal);
    assert_eq!(app.input, "cargo test");
}

#[test]
fn test_history_search_cancel_restores() {
    let mut app = App::new();
    app.input = "partial text".into();
    app.cursor = app.input.len();

    app.start_history_search();
    assert_eq!(app.mode, Mode::HistorySearch);

    // Cancel restores saved input.
    app.history_search_cancel();
    assert_eq!(app.mode, Mode::Normal);
    assert_eq!(app.input, "partial text");
}

#[test]
fn test_history_search_no_match() {
    let mut app = App::new();
    app.history.push("hello world".into());

    app.start_history_search();
    app.history_search_query = "xyz".into();
    app.history_search_index = Some(0);

    let matches = app.history_search_matches();
    assert!(matches.is_empty());
    assert_eq!(app.history_search_current_match(), None);
}

#[test]
fn test_help_opens_shortcuts_overlay() {
    let app = App::new();
    let result = app.handle_slash("/help");
    assert!(matches!(result, SlashResult::OpenHelp));
}

#[test]
fn test_thinking_no_arg_opens_picker() {
    let app = App::new();
    let result = app.handle_slash("/thinking");
    assert!(matches!(result, SlashResult::OpenThinkingVariantPicker));
}

#[test]
fn test_thinking_picker_uses_model_variants() {
    let mut app = App::new();
    app.status.model = "gpt-5.6-sol".into();
    app.thinking_variants.insert(
        "gpt-5.6-sol".into(),
        vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
            "max".into(),
            "ultra".into(),
        ],
    );
    app.open_thinking_variant_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.kind, "thinking_variant");
    // "Off" + the model's six real variants — not the old hardcoded
    // ["high", "max", "thinking"].
    assert_eq!(picker.items.len(), 7);
    assert_eq!(picker.items[0].id, "off");
    let names: Vec<&str> = picker.items[1..].iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        names,
        vec!["low", "medium", "high", "xhigh", "max", "ultra"]
    );
}

#[test]
fn thinking_picker_uses_selected_provider_for_duplicate_model_ids() {
    let mut app = App::new();
    app.status.provider = "one".into();
    app.status.model = "hy3".into();
    let model = |provider: &str, levels: &[&str]| mew_protocol::ModelInfo {
        id: format!("{provider}/hy3"),
        provider: provider.into(),
        model: "hy3".into(),
        display_name: None,
        description: None,
        thinking_variants: levels
            .iter()
            .map(|name| mew_protocol::ThinkingVariantInfo {
                name: (*name).into(),
            })
            .collect(),
        thinking_budget: None,
        thinking_always_on: false,
        context_window: None,
    };
    app.apply_daemon_notification(&mew_protocol::ServerMessage::ModelList {
        models: vec![model("one", &["low", "high"]), model("two", &["high"])],
    });
    app.open_thinking_variant_picker();
    assert_eq!(
        app.picker
            .as_ref()
            .unwrap()
            .items
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>(),
        vec!["off", "low", "high"]
    );
    app.open_thinking_variant_picker_for(Some("two/hy3"));
    assert_eq!(
        app.picker
            .as_ref()
            .unwrap()
            .items
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>(),
        vec!["off", "high"]
    );
}

#[test]
fn thinking_picker_omits_off_for_thinking_always_on_models() {
    let mut app = App::new();
    app.status.provider = "minimax-coding-plan".into();
    app.status.model = "MiniMax-M4".into();
    app.apply_daemon_notification(&mew_protocol::ServerMessage::ModelList {
        models: vec![mew_protocol::ModelInfo {
            id: "minimax-coding-plan/MiniMax-M4".into(),
            provider: "minimax-coding-plan".into(),
            model: "MiniMax-M4".into(),
            display_name: None,
            description: None,
            thinking_variants: ["low", "medium", "high", "xhigh", "max"]
                .iter()
                .map(|name| mew_protocol::ThinkingVariantInfo {
                    name: (*name).into(),
                })
                .collect(),
            thinking_budget: None,
            thinking_always_on: true,
            context_window: Some(1_000_000),
        }],
    });
    assert!(app.model_thinking_always_on(None));
    app.open_thinking_variant_picker();
    let ids: Vec<&str> = app
        .picker
        .as_ref()
        .unwrap()
        .items
        .iter()
        .map(|i| i.id.as_str())
        .collect();
    assert_eq!(ids, vec!["low", "medium", "high", "xhigh", "max"]);
}

#[test]
fn test_thinking_picker_no_variants_shows_only_off() {
    let mut app = App::new();
    app.status.model = "unknown-model".into();
    app.open_thinking_variant_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.items.len(), 1);
    assert_eq!(picker.items[0].id, "off");
}

#[test]
fn test_thinking_variant_picker_strips_provider_prefix() {
    // The model picker uses "provider/model" IDs (e.g.
    // "opencode-zen/claude-sonnet-4-6"), but thinking_variants is keyed by
    // the bare model id. open_thinking_variant_picker_for must strip the
    // provider prefix to find the variants.
    let mut app = App::new();
    app.status.model = "some-other-model".into();
    app.thinking_variants.insert(
        "claude-sonnet-4-6".into(),
        vec!["low".into(), "high".into(), "max".into()],
    );
    // Pass the full "provider/model" format, as the model picker would.
    app.open_thinking_variant_picker_for(Some("opencode-zen/claude-sonnet-4-6"));
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.kind, "thinking_variant");
    // "Off" + 3 variants.
    assert_eq!(picker.items.len(), 4);
    let names: Vec<&str> = picker.items[1..].iter().map(|i| i.id.as_str()).collect();
    assert_eq!(names, vec!["low", "high", "max"]);
}

#[test]
fn test_thinking_variant_picker_for_bare_model_id() {
    // When passed a bare model id (no provider prefix), it should still work.
    let mut app = App::new();
    app.status.model = "wrong-model".into();
    app.thinking_variants
        .insert("k3".into(), vec!["low".into(), "high".into(), "max".into()]);
    app.open_thinking_variant_picker_for(Some("k3"));
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.items.len(), 4);
    let names: Vec<&str> = picker.items[1..].iter().map(|i| i.id.as_str()).collect();
    assert_eq!(names, vec!["low", "high", "max"]);
}

#[test]
fn test_model_list_refreshes_open_model_picker_preserving_filter_and_selection() {
    let model = |provider: &str, name: &str| mew_protocol::ModelInfo {
        id: format!("{provider}/{name}"),
        provider: provider.into(),
        model: name.into(),
        display_name: None,
        description: Some("ctx".into()),
        thinking_variants: Vec::new(),
        thinking_budget: None,
        thinking_always_on: false,
        context_window: None,
    };

    let mut app = App::new();
    app.apply_daemon_notification(&mew_protocol::ServerMessage::ModelList {
        models: vec![model("openai", "gpt-5"), model("openai", "gpt-5-mini")],
    });
    app.open_model_picker();
    app.picker.as_mut().unwrap().selected = 1;

    // Async refresh arrives with a new AGY model while picker is open.
    app.apply_daemon_notification(&mew_protocol::ServerMessage::ModelList {
        models: vec![
            model("antigravity", "gemini-4-neon"),
            model("openai", "gpt-5"),
            model("openai", "gpt-5-mini"),
        ],
    });
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.items.len(), 3);
    assert_eq!(picker.items[0].id, "antigravity/gemini-4-neon");
    assert_eq!(
        picker.selected_item().map(|item| item.id.as_str()),
        Some("openai/gpt-5-mini")
    );

    // Filter stays active and matches newly arrived model.
    app.picker.as_mut().unwrap().filter = "gemini".into();
    app.apply_daemon_notification(&mew_protocol::ServerMessage::ModelList {
        models: vec![
            model("antigravity", "gemini-4-neon"),
            model("antigravity", "gemini-4-carbon"),
            model("openai", "gpt-5"),
        ],
    });
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.filter, "gemini");
    let filtered: Vec<&str> = picker.filtered().iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        filtered,
        vec!["antigravity/gemini-4-neon", "antigravity/gemini-4-carbon"]
    );
    assert_eq!(
        picker.selected_item().map(|item| item.id.as_str()),
        Some("antigravity/gemini-4-neon")
    );
}

#[test]
fn test_model_picker_has_thinking_hint() {
    let mut app = App::new();
    app.open_model_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.kind, "model");
    assert!(picker.hint.is_some());
    assert!(picker.hint.as_ref().unwrap().contains("thinking"));
}

#[test]
fn test_model_picker_shows_recent_section() {
    let mut app = App::new();
    app.models = vec![
        ("kimi/k3".into(), "kimi · openai".into()),
        ("opencode-zen/claude-sonnet-4-6".into(), "anthropic".into()),
    ];
    app.recent_models = vec!["kimi/k3".into()];

    app.open_model_picker();
    let picker = app.picker.as_ref().unwrap();

    // First item should be the "Recent" header.
    assert!(picker.items[0].header);
    assert_eq!(picker.items[0].label, "Recent");

    // Second item should be the recent model.
    assert_eq!(picker.items[1].id, "kimi/k3");
    assert!(!picker.items[1].header);

    // Third item should be the "All Models" header.
    assert!(picker.items[2].header);
    assert_eq!(picker.items[2].label, "All Models");

    // Remaining items should be the full model list.
    assert_eq!(picker.items[3].id, "kimi/k3");
    assert_eq!(picker.items[4].id, "opencode-zen/claude-sonnet-4-6");

    // Selection should start on the first recent model (index 1), not the header.
    assert_eq!(picker.selected, 1);
}

#[test]
fn test_model_picker_no_recent_section_when_empty() {
    let mut app = App::new();
    app.models = vec![("kimi/k3".into(), "kimi · openai".into())];
    app.recent_models = vec![];

    app.open_model_picker();
    let picker = app.picker.as_ref().unwrap();

    // No headers should be present.
    assert!(!picker.items.iter().any(|i| i.header));
    assert_eq!(picker.items.len(), 1);
    assert_eq!(picker.selected, 0);
}

#[test]
fn test_model_picker_recent_filters_unknown_models() {
    let mut app = App::new();
    app.models = vec![("kimi/k3".into(), "kimi · openai".into())];
    // Include a model that's no longer available.
    app.recent_models = vec!["kimi/k3".into(), "old-provider/dead-model".into()];

    app.open_model_picker();
    let picker = app.picker.as_ref().unwrap();

    // The dead model should not appear in the Recent section.
    // Count items between the "Recent" header and "All Models" header.
    let in_recent_section = picker
        .items
        .iter()
        .skip_while(|i| !i.header || i.label != "Recent")
        .skip(1) // skip the "Recent" header itself
        .take_while(|i| !i.header) // until "All Models" header
        .collect::<Vec<_>>();
    assert_eq!(in_recent_section.len(), 1);
    assert_eq!(in_recent_section[0].id, "kimi/k3");
}

#[test]
fn test_picker_move_selection_skips_headers() {
    let mut app = App::new();
    app.models = vec![
        ("kimi/k3".into(), "desc1".into()),
        ("opencode-zen/claude".into(), "desc2".into()),
    ];
    app.recent_models = vec!["kimi/k3".into()];
    app.open_model_picker();

    let picker = app.picker.as_ref().unwrap();
    // Items: [Header: Recent, kimi/k3, Header: All Models, kimi/k3, claude]
    assert_eq!(picker.items.len(), 5);

    // Selection starts at index 1 (first recent model).
    assert_eq!(picker.selected, 1);

    // Move down — should skip the "All Models" header and land on kimi/k3 (index 3).
    app.picker_down();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.selected, 3);

    // Move down again — should land on claude (index 4).
    app.picker_down();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.selected, 4);

    // Move down — should wrap to index 1 (skipping header at 0).
    app.picker_down();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.selected, 1);
}

#[test]
fn test_picker_filtered_hides_headers() {
    let mut app = App::new();
    app.models = vec![("kimi/k3".into(), "desc1".into())];
    app.recent_models = vec!["kimi/k3".into()];
    app.open_model_picker();

    // Type a filter — headers should be hidden.
    if let Some(ref mut p) = app.picker {
        p.filter = "kimi".into();
    }

    let picker = app.picker.as_ref().unwrap();
    let filtered = picker.filtered();
    // No headers in filtered results.
    assert!(!filtered.iter().any(|i| i.header));
    // The recent shortcut and full-list entry represent one model.
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, "kimi/k3");
}

#[test]
fn test_model_picker_search_preserves_distinct_provider_models() {
    let mut app = App::new();
    app.models = vec![
        ("codex/gpt-6.1-sol".into(), "sol model".into()),
        ("openai/gpt-6.1-sol".into(), "sol model".into()),
    ];
    app.recent_models = vec!["codex/gpt-6.1-sol".into()];
    app.open_model_picker();

    let picker = app.picker.as_mut().unwrap();
    for query in ["6.1", "SOL MODEL"] {
        picker.filter = query.into();
        let ids: Vec<&str> = picker
            .filtered()
            .iter()
            .map(|item| item.id.as_str())
            .collect();
        assert_eq!(ids, vec!["codex/gpt-6.1-sol", "openai/gpt-6.1-sol"]);
    }

    // Clearing search restores both the Recent and All Models sections.
    picker.filter.clear();
    assert_eq!(picker.filtered().len(), 5);
}

#[test]
fn test_active_thinking_variant_updates_from_daemon_notification() {
    let mut app = App::new();
    assert!(app.active_thinking_variant.is_none());

    // Simulate daemon sending ThinkingVariantChanged { variant: Some("high") }
    let msg = mew_protocol::ServerMessage::ThinkingVariantChanged {
        variant: Some("high".into()),
    };
    app.apply_daemon_notification(&msg);
    assert_eq!(app.active_thinking_variant.as_deref(), Some("high"));

    // Simulate disabling thinking
    let msg = mew_protocol::ServerMessage::ThinkingVariantChanged { variant: None };
    app.apply_daemon_notification(&msg);
    assert!(app.active_thinking_variant.is_none());
}

#[test]
fn test_model_list_populates_picker_state() {
    let mut app = App::new();
    app.status.provider = "kimi".into();
    app.status.model = "k3".into();
    assert!(app.models.is_empty());
    assert!(app.thinking_variants.is_empty());

    let msg = mew_protocol::ServerMessage::ModelList {
        models: vec![
            mew_protocol::ModelInfo {
                id: "kimi/k3".into(),
                provider: "kimi".into(),
                model: "k3".into(),
                display_name: None,
                description: Some("256k ctx · reasoning".into()),
                thinking_variants: vec![
                    mew_protocol::ThinkingVariantInfo {
                        name: "high".into(),
                    },
                    mew_protocol::ThinkingVariantInfo { name: "max".into() },
                ],
                thinking_budget: None,
                thinking_always_on: false,
                context_window: Some(256_000),
            },
            mew_protocol::ModelInfo {
                id: "deepseek/deepseek-v4-flash".into(),
                provider: "deepseek".into(),
                model: "deepseek-v4-flash".into(),
                display_name: None,
                description: None,
                thinking_variants: vec![],
                thinking_budget: None,
                thinking_always_on: false,
                context_window: None,
            },
        ],
    };
    app.apply_daemon_notification(&msg);

    assert_eq!(
        app.models,
        vec![
            ("kimi/k3".to_string(), "256k ctx · reasoning".to_string()),
            (
                "deepseek/deepseek-v4-flash".to_string(),
                "deepseek".to_string()
            ),
        ]
    );
    // Thinking variants keyed by provider and model id; models without variants
    // are omitted.
    assert_eq!(
        app.thinking_variants.get("kimi/k3").map(Vec::as_slice),
        Some(["high".to_string(), "max".to_string()].as_slice())
    );
    assert!(!app.thinking_variants.contains_key("deepseek-v4-flash"));
    // Active model's context window is refreshed.
    assert_eq!(app.status.context_window, 256_000);
}

#[test]
fn test_change_stats_and_flagged_files_reduce() {
    let mut app = App::new();
    app.status.session_id = "sess_1".into();

    // Local mode: FileDelta accumulates per-file stats.
    app.handle_agent_event(mew_agent::AgentEvent::FileDelta {
        path: "src/main.rs".into(),
        added: 10,
        removed: 2,
    });
    app.handle_agent_event(mew_agent::AgentEvent::FileDelta {
        path: "src/lib.rs".into(),
        added: 5,
        removed: 0,
    });
    assert_eq!(app.change_stats.added, 15);
    assert_eq!(app.change_stats.removed, 2);
    assert_eq!(
        app.change_stats.files,
        vec!["src/main.rs".to_string(), "src/lib.rs".to_string()]
    );

    // Local mode: FlaggedFilesChanged replaces the flagged set.
    app.handle_agent_event(mew_agent::AgentEvent::FlaggedFilesChanged {
        files: vec![mew_agent::FlaggedFileInfo {
            path: "src/main.rs".into(),
            reason: Some("important".into()),
        }],
    });
    assert_eq!(app.flagged_files.len(), 1);
    assert_eq!(app.flagged_files[0].path, "src/main.rs");

    // Daemon mode: SessionStatsChanged updates totals for the active
    // session only.
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionStatsChanged {
        session_id: "sess_2".into(),
        added: 99,
        removed: 99,
        files_changed: 1,
    });
    assert_eq!(app.change_stats.added, 15, "other session must not apply");
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionStatsChanged {
        session_id: "sess_1".into(),
        added: 20,
        removed: 4,
        files_changed: 2,
    });
    assert_eq!(app.change_stats.added, 20);
    assert_eq!(app.change_stats.removed, 4);

    // Daemon mode: FlaggedFilesChanged replaces the flagged set.
    app.apply_daemon_notification(&mew_protocol::ServerMessage::FlaggedFilesChanged {
        session_id: "sess_1".into(),
        files: vec![mew_protocol::FlaggedFileWire {
            path: "README.md".into(),
            reason: None,
        }],
    });
    assert_eq!(app.flagged_files.len(), 1);
    assert_eq!(app.flagged_files[0].path, "README.md");
}

#[test]
fn test_session_list_syncs_active_change_stats() {
    let mut app = App::new();
    app.status.session_id = "sess_1".into();
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionList {
        sessions: vec![mew_protocol::SessionInfo {
            session_id: "sess_1".into(),
            state: mew_protocol::SessionState::Active,
            model: None,
            provider: None,
            created_at: 0,
            last_message_at: None,
            title: None,
            summary: None,
            client_count: 1,
            cwd: None,
            scratch: false,
            workspace_path: None,
            last_turn_failed: false,
            archived: false,
            pinned: false,
            group_id: None,
            change_stats: Some(mew_session::ChangeStats {
                added: 7,
                removed: 3,
                files: vec!["a.rs".into()],
            }),
            usage: None,
            context_tokens: None,
            pending_permissions: 0,
            pending_questions: 0,
            first_message: None,
            last_message: None,
        }],
    });
    assert_eq!(app.change_stats.added, 7);
    assert_eq!(app.change_stats.files, vec!["a.rs".to_string()]);
}

#[test]
fn test_session_list_sorted_by_last_seen() {
    fn info(id: &str, created_at: i64, last_message_at: Option<i64>) -> mew_protocol::SessionInfo {
        mew_protocol::SessionInfo {
            session_id: id.into(),
            state: mew_protocol::SessionState::Idle,
            model: None,
            provider: None,
            created_at,
            last_message_at,
            title: None,
            summary: None,
            client_count: 0,
            cwd: None,
            scratch: false,
            workspace_path: None,
            last_turn_failed: false,
            archived: false,
            pinned: false,
            group_id: None,
            change_stats: None,
            usage: None,
            context_tokens: None,
            pending_permissions: 0,
            pending_questions: 0,
            first_message: None,
            last_message: None,
        }
    }

    let mut app = App::new();
    // Deliberately out of order: "old" has the newest message, "fresh" has
    // no last_message_at and falls back to created_at, "mid" sits between.
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionList {
        sessions: vec![
            info("mid", 100, Some(200)),
            info("old", 10, Some(300)),
            info("fresh", 250, None),
        ],
    });
    let ids: Vec<&str> = app
        .daemon_sessions
        .iter()
        .map(|s| s.session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["old", "fresh", "mid"],
        "sessions must be newest-first by last_message_at (created_at fallback)"
    );
}

#[test]
fn test_session_list_seeds_active_context_tokens() {
    let mut app = App::new();
    app.status.session_id = "sess_1".into();
    let mut info = mew_protocol::SessionInfo {
        session_id: "sess_1".into(),
        state: mew_protocol::SessionState::Active,
        model: None,
        provider: None,
        created_at: 0,
        last_message_at: None,
        title: None,
        summary: None,
        client_count: 1,
        cwd: None,
        scratch: false,
        workspace_path: None,
        last_turn_failed: false,
        archived: false,
        pinned: false,
        group_id: None,
        change_stats: None,
        usage: None,
        context_tokens: Some(99_000),
        pending_permissions: 0,
        pending_questions: 0,
        first_message: None,
        last_message: None,
    };
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionList {
        sessions: vec![info.clone()],
    });
    assert_eq!(
        app.status.context_tokens, 99_000,
        "attaching must seed the context reading from the session list"
    );

    // A list without a reading (older daemon) leaves the live value alone.
    app.status.context_tokens = 12_345;
    info.context_tokens = None;
    app.apply_daemon_notification(&mew_protocol::ServerMessage::SessionList {
        sessions: vec![info],
    });
    assert_eq!(app.status.context_tokens, 12_345);
}

#[test]
fn test_theme_no_arg_opens_picker() {
    let app = App::new();
    let result = app.handle_slash("/theme");
    assert!(matches!(result, SlashResult::OpenThemePicker));
}

#[test]
fn test_message_end_tracks_current_context_tokens() {
    let mut app = App::new();
    let message_end = |input: u32, output: u32| {
        mew_agent::AgentEvent::Provider(mew_provider::ProviderEvent::MessageEnd {
            finish: mew_message::Finish::Stop,
            usage: mew_message::Tokens {
                input,
                output,
                ..Default::default()
            },
            cost: 0.01,
        })
    };

    // Each MessageEnd reports that request's prompt size, i.e. the current
    // context occupancy. The status must snapshot it, not accumulate a
    // lifetime total.
    app.handle_agent_event(message_end(1_500, 200));
    assert_eq!(app.status.context_tokens, 1_500);
    app.handle_agent_event(message_end(2_100, 300));
    assert_eq!(
        app.status.context_tokens, 2_100,
        "context usage must track the latest request, not sum all requests"
    );

    // Zero usage means a synthetic completion (slash output, harness);
    // it must not clobber the live reading.
    app.handle_agent_event(message_end(0, 0));
    assert_eq!(app.status.context_tokens, 2_100);
}

#[test]
fn test_theme_picker_lists_themes() {
    let mut app = App::new();
    let available = crate::theme::Theme::list_available();
    app.open_theme_picker();
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.kind, "theme");
    assert_eq!(picker.items.len(), available.len());
}

#[test]
fn test_sessions_no_arg_opens_daemon_picker_in_daemon_mode() {
    let mut app = App::new();
    app.daemon_mode = true;
    let result = app.handle_slash("/sessions");
    assert!(matches!(result, SlashResult::OpenSessionPicker));
}

#[test]
fn test_resume_no_arg_opens_daemon_picker_in_daemon_mode() {
    let mut app = App::new();
    app.daemon_mode = true;
    let result = app.handle_slash("/resume");
    assert!(matches!(result, SlashResult::OpenSessionPicker));
}

#[test]
fn test_command_palette_includes_all_commands() {
    let mut app = App::new();
    app.open_command_palette();
    let picker = app.picker.as_ref().unwrap();
    // The palette has the 5 original items (switch-model, thinking-variant,
    // settings, clear, quit) plus all unique builtin slash commands except
    // /clear, /quit, /model, /thinking, /help (already represented or
    // is the palette itself). Note: /q is a handle_slash alias, not in
    // builtin_slash_commands().
    let builtin = App::builtin_slash_commands();
    let unique_names: std::collections::HashSet<&str> =
        builtin.iter().map(|c| c.name.as_str()).collect();
    let excluded = 5; // /clear, /quit, /model, /thinking, /help
    let expected = 5 + unique_names.len() - excluded;
    assert_eq!(
        picker.items.len(),
        expected,
        "palette has {} items, expected {} (5 original + {} slash commands)",
        picker.items.len(),
        expected,
        unique_names.len() - excluded
    );
}

#[test]
fn test_cost_still_dumps_text() {
    let app = App::new();
    let result = app.handle_slash("/cost");
    assert!(matches!(result, SlashResult::Message(_)));
}

/// AC.12: PartStart on an existing assistant message marks chat dirty.
/// Before the fix, the existing-message branch returned before
/// calling mark_chat_dirty(), causing stale renders.
#[test]
fn test_partstart_existing_message_dirty() {
    let mut app = App::new();

    // Start with a clean dirty state.
    app.chat_dirty = None;

    // Push an initial assistant message so there's an existing one
    // to append to.
    app.messages.push(Message {
        id: ulid::Ulid::new(),
        session_id: ulid::Ulid::new(),
        role: Role::Assistant,
        parts: vec![],
        time: mew_message::Time {
            created: chrono::Utc::now().timestamp_millis(),
            completed: None,
        },
        assistant: None,
    });

    // Simulate PartStart(Text) arriving for the existing message.
    let part = Part::Text(mew_message::TextPart {
        base: mew_message::PartBase {
            id: mew_message::PartId::new(),
            message_id: mew_message::MessageId::new(),
            session_id: mew_message::SessionId::new(),
        },
        text: "hello".into(),
        synthetic: false,
    });
    app.handle_agent_event(mew_agent::AgentEvent::Provider(
        mew_provider::ProviderEvent::PartStart { part },
    ));

    // The chat should be marked dirty — before the fix, this was None.
    assert!(
        app.chat_dirty.is_some(),
        "PartStart on existing assistant message must mark chat dirty"
    );
}

/// AC.10: A message with two text parts does not thrash the markdown cache.
/// The cache is keyed by PartId, so each text part gets its own entry.
/// Verify by inserting cache entries for both PartIds and confirming
/// neither is evicted — if the cache were keyed by MessageId, the second
/// insert would overwrite the first.
#[test]
fn test_multipart_cache_keyed_by_partid() {
    let mut app = App::new();

    let part1_id = mew_message::PartId::new();
    let part2_id = mew_message::PartId::new();
    let msg_id = mew_message::MessageId::new();
    let sess_id = mew_message::SessionId::new();

    let msg = Message {
        id: msg_id,
        session_id: sess_id,
        role: Role::Assistant,
        parts: vec![
            Part::Text(mew_message::TextPart {
                base: mew_message::PartBase {
                    id: part1_id,
                    message_id: msg_id,
                    session_id: sess_id,
                },
                text: "First text".into(),
                synthetic: false,
            }),
            Part::Text(mew_message::TextPart {
                base: mew_message::PartBase {
                    id: part2_id,
                    message_id: msg_id,
                    session_id: sess_id,
                },
                text: "Second text".into(),
                synthetic: false,
            }),
        ],
        time: mew_message::Time {
            created: chrono::Utc::now().timestamp_millis(),
            completed: None,
        },
        assistant: None,
    };
    app.messages.push(msg);

    // Simulate rendering both parts into the cache — each part gets
    // its own cache entry keyed by PartId.
    app.rendered_md_cache.insert(
        part1_id,
        (
            80,
            "first".to_string(),
            std::rc::Rc::new(ratatui_mdstream::RenderedLines::default()),
        ),
    );
    app.rendered_md_cache.insert(
        part2_id,
        (
            80,
            "second".to_string(),
            std::rc::Rc::new(ratatui_mdstream::RenderedLines::default()),
        ),
    );

    // Both entries must survive — if the cache were keyed by MessageId,
    // the second insert would have evicted the first.
    assert_eq!(
        app.rendered_md_cache.len(),
        2,
        "cache should hold 2 entries for 2 PartIds in one message"
    );
    assert!(
        app.rendered_md_cache.contains_key(&part1_id),
        "first PartId should have a cache entry"
    );
    assert!(
        app.rendered_md_cache.contains_key(&part2_id),
        "second PartId should have a cache entry"
    );
}

/// AC.13: Verify that the render cache coalesces multiple deltas between
/// renders. This tests the render-cache invariant (dirty flag batches
/// multiple deltas into one rebuild), which is the mechanism the drain loop
/// relies on. The drain loop itself (event_rx batching in run_tui) is not
/// tested here — that would require simulating the event channel.
#[test]
fn test_render_cache_batches_deltas() {
    let mut app = App::new();
    app.streaming = true;

    // Create an assistant message with a text part to stream into.
    let part_id = mew_message::PartId::new();
    let msg_id = mew_message::MessageId::new();
    let sess_id = mew_message::SessionId::new();

    app.messages.push(Message {
        id: msg_id,
        session_id: sess_id,
        role: Role::Assistant,
        parts: vec![Part::Text(mew_message::TextPart {
            base: mew_message::PartBase {
                id: part_id,
                message_id: msg_id,
                session_id: sess_id,
            },
            text: String::new(),
            synthetic: false,
        })],
        time: mew_message::Time {
            created: chrono::Utc::now().timestamp_millis(),
            completed: None,
        },
        assistant: None,
    });

    // Initialize the markdown stream for the text part.
    app.md_stream = Some(mdstream::MdStream::new(mdstream::Options::default()));
    app.md_state = mdstream::DocumentState::new();

    // Reset render_count to start fresh.
    app.render_count = 0;

    // Simulate 10 char-granularity deltas arriving in drain batches.
    // The drain cap is 4, so we process 4 deltas, render, repeat.
    const STREAMING_DRAIN_LIMIT: usize = 4;
    let deltas: Vec<char> = "helloworld".chars().collect();

    for chunk in deltas.chunks(STREAMING_DRAIN_LIMIT) {
        // Feed up to STREAMING_DRAIN_LIMIT deltas (simulating one drain batch).
        for ch in chunk {
            app.handle_agent_event(mew_agent::AgentEvent::Provider(
                mew_provider::ProviderEvent::PartDelta {
                    part_id,
                    field: "text",
                    delta: ch.to_string(),
                },
            ));
        }
        // Render after the drain batch (simulates one frame).
        app.ensure_chat_rendered(80, 80, 24);
    }

    // With batching, we expect exactly ceil(10/4) = 3 renders.
    // A broken cache that re-renders on every delta would give 10.
    assert_eq!(
        app.render_count, 3,
        "expected exactly 3 render rebuilds for 10 deltas in batches of 4 \
             (got {} — broken would be 10)",
        app.render_count
    );
}

// --- thinking token-budget row ---

fn qwen_budget() -> mew_protocol::ThinkingBudgetInfo {
    mew_protocol::ThinkingBudgetInfo {
        min: 0,
        max: 262_144,
        step: 1024,
        default: 131_072,
        by_effort: vec![
            ("low".to_owned(), 4096),
            ("medium".to_owned(), 16_384),
            ("xhigh".to_owned(), 262_144),
        ],
    }
}

fn open_qwen_thinking_picker(app: &mut App) {
    app.status.model = "qwen3.8-max".into();
    app.thinking_variants.insert(
        "qwen3.8-max".into(),
        vec!["low".into(), "medium".into(), "xhigh".into()],
    );
    app.thinking_budget
        .insert("qwen3.8-max".into(), qwen_budget());
    app.open_thinking_variant_picker_for(None);
}

fn select_budget_row(app: &mut App) {
    let picker = app.picker.as_mut().expect("picker open");
    picker.selected = picker
        .items
        .iter()
        .position(|i| i.id == "budget")
        .expect("budget row present");
}

fn budget_draft(app: &App) -> String {
    app.picker
        .as_ref()
        .and_then(|p| p.budget.as_ref())
        .map(|b| b.draft.clone())
        .expect("budget draft present")
}

/// Extract the variant string from a SetThinkingVariant action (for
/// assertion ergonomics; `Action` doesn't implement PartialEq).
fn thinking_action(action: Option<crate::events::Action>) -> Option<String> {
    match action {
        Some(crate::events::Action::SetThinkingVariant(variant)) => Some(variant),
        _ => None,
    }
}

fn key(code: crossterm::event::KeyCode) -> crossterm::event::KeyEvent {
    crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE)
}

#[test]
fn ctrl_up_guides_oldest_queued_message() {
    use crate::events::Action;
    let mut app = App::new();
    app.streaming = true;
    app.queued_messages = vec!["first".into(), "second".into()];

    let ctrl_up = crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Up,
        crossterm::event::KeyModifiers::CONTROL,
    );
    let action = crate::events::handle_key_event(&mut app, ctrl_up);
    assert!(matches!(action, Some(Action::GuideQueued {text,..}) if text == "first"));
    // The guided message is popped from the queue; the rest remain.
    assert_eq!(app.queued_messages, vec!["second".to_string()]);
}

#[test]
fn ctrl_up_without_queued_message_is_noop() {
    let mut app = App::new();
    app.streaming = true;
    app.queued_messages.clear();
    let ctrl_up = crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Up,
        crossterm::event::KeyModifiers::CONTROL,
    );
    let action = crate::events::handle_key_event(&mut app, ctrl_up);
    assert!(action.is_none());
}

#[test]
fn test_thinking_picker_budget_row_only_with_metadata() {
    let mut app = App::new();
    app.status.model = "qwen3.8-max".into();
    // No budget metadata → no budget row.
    app.open_thinking_variant_picker_for(None);
    let picker = app.picker.as_ref().unwrap();
    assert!(!picker.items.iter().any(|i| i.id == "budget"));
    assert!(picker.budget.is_none());

    // With budget metadata → budget row appended after the variants.
    open_qwen_thinking_picker(&mut app);
    let picker = app.picker.as_ref().unwrap();
    let ids: Vec<&str> = picker.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["off", "low", "medium", "xhigh", "budget"]);
    assert!(picker.budget.is_some());
}

#[test]
fn test_thinking_picker_budget_draft_seeding() {
    // Active budget:<n> variant wins.
    let mut app = App::new();
    app.active_thinking_variant = Some("budget:4096".into());
    open_qwen_thinking_picker(&mut app);
    assert_eq!(budget_draft(&app), "4096");

    // Active effort maps through by_effort.
    let mut app = App::new();
    app.active_thinking_variant = Some("medium".into());
    open_qwen_thinking_picker(&mut app);
    assert_eq!(budget_draft(&app), "16384");

    // Nothing set → metadata default.
    let mut app = App::new();
    open_qwen_thinking_picker(&mut app);
    assert_eq!(budget_draft(&app), "131072");
}

#[test]
fn test_budget_keys_step_type_and_backspace() {
    let mut app = App::new();
    open_qwen_thinking_picker(&mut app);
    select_budget_row(&mut app);

    // First digit replaces the seeded value, later digits append.
    assert!(
        crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Char('8')))
            .is_none()
    );
    assert_eq!(budget_draft(&app), "8");
    assert!(
        crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Char('1')))
            .is_none()
    );
    assert_eq!(budget_draft(&app), "81");

    // Right steps up by one step, snapped; Left steps back down.
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Right));
    assert_eq!(budget_draft(&app), "1024");
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Left));
    assert_eq!(budget_draft(&app), "0");

    // Backspace pops digits; an emptied draft reseeds to the default.
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Right));
    assert_eq!(budget_draft(&app), "1024");
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Backspace));
    assert_eq!(budget_draft(&app), "102");
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Backspace));
    assert_eq!(budget_draft(&app), "10");
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Backspace));
    assert_eq!(budget_draft(&app), "1");
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Backspace));
    assert_eq!(budget_draft(&app), "131072");
}

#[test]
fn test_budget_clamps_at_range_edges() {
    let mut app = App::new();
    open_qwen_thinking_picker(&mut app);
    select_budget_row(&mut app);

    // Left at the default never goes below min.
    for _ in 0..200 {
        crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Left));
    }
    assert_eq!(budget_draft(&app), "0");

    // Right never goes above max.
    for _ in 0..300 {
        crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Right));
    }
    assert_eq!(budget_draft(&app), "262144");
}

#[test]
fn test_budget_enter_commits_budget_variant() {
    let mut app = App::new();
    open_qwen_thinking_picker(&mut app);
    select_budget_row(&mut app);

    // Type an on-step value, then Enter commits `budget:<snapped>` and closes.
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Char('8')));
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Char('1')));
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Char('9')));
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Char('2')));
    let action = crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Enter));
    assert_eq!(thinking_action(action), Some("budget:8192".into()));
    assert!(app.picker.is_none());

    // Reopen: Enter on an off-step typed value commits the snapped value.
    open_qwen_thinking_picker(&mut app);
    select_budget_row(&mut app);
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Char('1')));
    crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Char('9')));
    let action = crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Enter));
    assert_eq!(thinking_action(action), Some("budget:0".into()));
}

#[test]
fn test_budget_mouse_click_drag_commit() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let mut app = App::new();
    open_qwen_thinking_picker(&mut app);
    let rect = ratatui::layout::Rect::new(10, 5, 20, 1);
    app.picker
        .as_mut()
        .unwrap()
        .budget
        .as_mut()
        .unwrap()
        .track_rect = Some(rect);

    let mouse = |kind: MouseEventKind, column: u16, row: u16| MouseEvent {
        kind,
        column,
        row,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };

    // Crossterm uses zero-based coordinates. Column 14 maps to
    // (14-10)/19 of the track, snapped to 55296 tokens.
    assert!(crate::events::handle_mouse_event(
        &mut app,
        mouse(MouseEventKind::Down(MouseButton::Left), 14, 5)
    )
    .is_none());
    assert_eq!(budget_draft(&app), "55296");
    // The click also selects the budget row so arrows keep working.
    assert_eq!(
        app.picker.as_ref().unwrap().selected_item().unwrap().id,
        "budget"
    );

    // Drag to the right end.
    crate::events::handle_mouse_event(
        &mut app,
        mouse(MouseEventKind::Drag(MouseButton::Left), 29, 5),
    );
    assert_eq!(budget_draft(&app), "262144");

    // Release commits `budget:<n>` and keeps the picker open.
    let action = crate::events::handle_mouse_event(
        &mut app,
        mouse(MouseEventKind::Up(MouseButton::Left), 29, 5),
    );
    assert_eq!(thinking_action(action), Some("budget:262144".into()));
    assert!(app.picker.is_some());
}

#[test]
fn test_budget_mouse_wheel_nudges_and_commits() {
    use crossterm::event::{MouseEvent, MouseEventKind};

    let mut app = App::new();
    open_qwen_thinking_picker(&mut app);
    select_budget_row(&mut app);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let rect = app
        .picker
        .as_ref()
        .unwrap()
        .budget
        .as_ref()
        .unwrap()
        .track_rect
        .unwrap();

    let mouse = |kind: MouseEventKind| MouseEvent {
        kind,
        column: rect.x,
        row: rect.y,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };

    // Wheel down over the track nudges down one step and commits.
    let action = crate::events::handle_mouse_event(&mut app, mouse(MouseEventKind::ScrollDown));
    assert_eq!(thinking_action(action), Some("budget:130048".into()));
    // Wheel up nudges up.
    let action = crate::events::handle_mouse_event(&mut app, mouse(MouseEventKind::ScrollUp));
    assert_eq!(thinking_action(action), Some("budget:131072".into()));
    // Wheel over the choices scrolls the list (moves selection) and leaves
    // the budget draft untouched.
    let selected_before = app.picker.as_ref().unwrap().selected;
    let off = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: app.picker_mouse.list.x,
        row: app.picker_mouse.list.y,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    assert!(crate::events::handle_mouse_event(&mut app, off).is_none());
    assert_ne!(
        app.picker.as_ref().unwrap().selected,
        selected_before,
        "wheel over the choices should scroll the list"
    );
    assert_eq!(
        budget_draft(&app),
        "131072",
        "budget draft must be untouched"
    );
}

#[test]
fn test_picker_mouse_wheel_scrolls_selection() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let mut app = App::new();
    app.open_command_palette();
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let choices = app.picker_mouse.list;
    let mouse = |kind: MouseEventKind| MouseEvent {
        kind,
        column: choices.x,
        row: choices.y,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    assert_eq!(app.picker.as_ref().unwrap().selected, 0);
    crate::events::handle_mouse_event(&mut app, mouse(MouseEventKind::ScrollDown));
    assert_eq!(app.picker.as_ref().unwrap().selected, 1);
    crate::events::handle_mouse_event(&mut app, mouse(MouseEventKind::ScrollUp));
    assert_eq!(app.picker.as_ref().unwrap().selected, 0);
    let outside = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 0,
        row: 0,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    crate::events::handle_mouse_event(&mut app, outside);
    assert_eq!(app.picker.as_ref().unwrap().selected, 0);
    // Clicking a rendered row selects it; Enter keeps the existing activation.
    let settings_row = app
        .picker_mouse
        .rows
        .iter()
        .find(|(_, index)| *index == 2)
        .unwrap()
        .0;
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: choices.x,
        row: settings_row,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    assert!(crate::events::handle_mouse_event(&mut app, click).is_none());
    assert_eq!(app.picker.as_ref().unwrap().selected, 2);
    assert!(matches!(
        crate::events::handle_key_event(&mut app, key(crossterm::event::KeyCode::Enter)),
        Some(crate::events::Action::OpenSettings)
    ));
}

#[test]
fn test_picker_row_scroll_keeps_selection_visible() {
    let mut h = crate::harness::Harness::new(80, 24);
    let items = (0..30)
        .map(|n| PickerItem {
            id: format!("skill{n}"),
            label: format!("@skill:skill{n}"),
            description:
                "a fairly long description that wraps across several rows inside the picker list"
                    .into(),
            ..Default::default()
        })
        .collect();
    open_test_picker(&mut h.app, "command", items);
    for _ in 0..29 {
        h.app.picker_down();
    }
    h.render();
    let picker = h.app.picker.as_ref().unwrap();
    assert_eq!(picker.selected, 29);
    assert!(
        picker.scroll > 0,
        "reaching the last item must scroll, scroll={}",
        picker.scroll
    );
    let rendered = h.render();
    assert!(
        rendered.contains("@skill:skill29"),
        "selected item must be visible:\n{rendered}"
    );
}

/// Locate the scrollbar column in a rendered frame. Returns the thumb rows
/// and the top/bottom rows of the scrollbar's full span (thumb and track
/// together) — the thumb replaces track cells, so the track symbol only
/// shows where the thumb isn't. Box borders also use '│', but they never
/// share a column with '█', so the column containing both is uniquely the
/// scrollbar column.
fn scrollbar_span(rendered: &str) -> Option<(Vec<usize>, usize, usize)> {
    let rows: Vec<&str> = rendered.lines().collect();
    let width = rows.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    for x in 0..width {
        let mut thumb = Vec::new();
        let mut span: Vec<usize> = Vec::new();
        for (y, line) in rows.iter().enumerate() {
            match line.chars().nth(x) {
                Some('│') => span.push(y),
                Some('█') => {
                    thumb.push(y);
                    span.push(y);
                }
                _ => {}
            }
        }
        if !span.is_empty() && !thumb.is_empty() {
            return Some((thumb, *span.first()?, *span.last()?));
        }
    }
    None
}

#[test]
fn test_picker_scrollbar_travels_full_track() {
    // Scrollbar content_length must be the scroll range (max_scroll + 1), not
    // the total row count: ratatui only parks the thumb at the track end when
    // position == content_length - 1, so the old `content_length = total`
    // call left the thumb short of the bottom at max scroll.
    let mut h = crate::harness::Harness::new(80, 24);
    let items = (0..30)
        .map(|n| PickerItem {
            id: format!("skill{n}"),
            label: format!("@skill:skill{n}"),
            description:
                "a fairly long description that wraps across several rows inside the picker list"
                    .into(),
            ..Default::default()
        })
        .collect();
    open_test_picker(&mut h.app, "command", items);

    // At the top the thumb starts on the scrollbar column's topmost row.
    let (thumb, top, _bottom) = scrollbar_span(&h.render()).expect("picker scrollbar must render");
    assert_eq!(
        thumb.first(),
        Some(&top),
        "at scroll=0 the thumb must start at the top of the track"
    );

    // Jump to the very bottom: select the last item (which advances scroll)
    // and force the offset to max; the draw pass keeps the selection in view
    // and clamps scroll to max_scroll.
    for _ in 0..29 {
        h.app.picker_down();
    }
    h.app.picker.as_mut().unwrap().scroll = usize::MAX;
    let (thumb, _top, bottom) = scrollbar_span(&h.render()).expect("picker scrollbar must render");
    assert_eq!(
        thumb.last(),
        Some(&bottom),
        "at max scroll the thumb must reach the bottom of the track"
    );
}

#[test]
fn test_chat_scrollbar_reaches_bottom() {
    // The chat scrollbar must park its thumb on the chat area's last row when
    // auto-scrolled to the bottom, not leave a gap of dead track.
    let mut h = crate::harness::Harness::new(80, 24);
    let long = (0..40)
        .map(|i| format!("line {i}: {}", "word ".repeat(20)))
        .collect::<Vec<_>>()
        .join("\n");
    h.say(&long);
    h.render(); // populates chat_area and builds the rendered chat
    let area = h.app.chat_area;
    assert!(area.height > 0, "chat area must be laid out");
    // Auto-scroll pins to the bottom; verify content actually overflows.
    assert!(
        h.app.max_scroll > 0,
        "chat must overflow to show a scrollbar, max_scroll={}",
        h.app.max_scroll
    );
    let sb_col = area.right().saturating_sub(1) as usize;
    let rendered = h.render();
    let rows: Vec<&str> = rendered.lines().collect();
    let thumb_last_row = rows
        .iter()
        .enumerate()
        .filter(|(_, l)| l.chars().nth(sb_col) == Some('█'))
        .map(|(i, _)| i)
        .next_back();
    assert_eq!(
        thumb_last_row,
        Some(area.bottom().saturating_sub(1) as usize),
        "thumb must sit on the chat area's last row at the bottom"
    );
}

#[test]
fn test_slash_scrollbar_reaches_bottom() {
    // Same scroll-range fix for the slash-command autocomplete popup.
    let mut h = crate::harness::Harness::new(80, 24);
    h.app.dynamic_slash_commands = (0..20)
        .map(|n| crate::app::SlashCommand {
            name: format!("command{n}"),
            description: "a slash command with a description".into(),
        })
        .collect();
    h.type_str("/");
    assert_eq!(h.app.mode, crate::app::Mode::SlashCommand);
    // Force the popup to the bottom; the draw pass clamps slash_scroll.
    h.app.slash_selected = h.app.filtered_slash_commands().len() - 1;
    h.app.slash_scroll = usize::MAX;
    let (thumb, _top, bottom) = scrollbar_span(&h.render()).expect("slash scrollbar must render");
    assert_eq!(
        thumb.last(),
        Some(&bottom),
        "at max scroll the thumb must reach the bottom of the track"
    );
}

#[test]
fn test_permission_max_scroll_accounts_for_wrapping() {
    // max_scroll must count wrapped display rows, not raw lines, so scroll
    // keys can reach the true bottom of long tool inputs.
    let perm = PermissionState {
        tool_name: "bash".into(),
        call_id: "c1".into(),
        input: serde_json::json!({ "data": "x".repeat(800) }),
        tx: None,
        selected: 0,
        scroll: 0,
        view: Default::default(),
    };
    // One raw line, but many wrapped rows at the default popup width: the
    // scroll range must be non-trivial.
    let max = perm
        .max_scroll(80, 24)
        .expect("wrapped input needs scrolling");
    assert!(max > 0, "wrapped content should scroll, got {max}");
    // A narrower terminal wraps to more rows, so the range grows.
    let narrow = perm.max_scroll(40, 24).expect("still scrolls when narrow");
    assert!(
        narrow > max,
        "narrower popup wraps to more rows: {narrow} vs {max}"
    );

    // Short inputs fit without scrolling.
    let short = PermissionState {
        tool_name: "bash".into(),
        call_id: "c2".into(),
        input: serde_json::json!({ "ok": true }),
        tx: None,
        selected: 0,
        scroll: 0,
        view: Default::default(),
    };
    assert_eq!(short.max_scroll(80, 24), None);
}

#[test]
fn test_permission_mouse_wheel_scrolls() {
    use crossterm::event::{MouseEvent, MouseEventKind};

    let mut app = App::new();
    app.mode = crate::app::Mode::PermissionPrompt;
    app.permission = Some(PermissionState {
        tool_name: "bash".into(),
        call_id: "c1".into(),
        input: serde_json::json!({ "data": "x".repeat(800) }),
        tx: None,
        selected: 0,
        scroll: 0,
        view: Default::default(),
    });
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let mouse = |kind: MouseEventKind| MouseEvent {
        kind,
        column: 30,
        row: 10,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    // Wheel down scrolls toward the bottom, clamped at max_scroll.
    let expected_max = {
        let perm = app.permission.as_ref().unwrap();
        perm.max_scroll(80, 24)
            .expect("wrapped input needs scrolling")
    };
    assert!(expected_max > 0);
    for _ in 0..10 {
        crate::events::handle_mouse_event(&mut app, mouse(MouseEventKind::ScrollDown));
    }
    let perm = app.permission.as_ref().unwrap();
    assert_eq!(perm.scroll, expected_max, "clamped at max_scroll");
    // Wheel up scrolls back toward the top.
    crate::events::handle_mouse_event(&mut app, mouse(MouseEventKind::ScrollUp));
    let perm = app.permission.as_ref().unwrap();
    assert_eq!(perm.scroll, expected_max - 1);
}

#[test]
fn test_model_list_populates_thinking_budget() {
    let mut app = App::new();
    assert!(app.thinking_budget.is_empty());

    let msg = mew_protocol::ServerMessage::ModelList {
        models: vec![
            mew_protocol::ModelInfo {
                id: "qwen/qwen3.8-max".into(),
                provider: "qwen".into(),
                model: "qwen3.8-max".into(),
                display_name: None,
                description: None,
                thinking_variants: vec![],
                thinking_budget: Some(qwen_budget()),
                thinking_always_on: false,
                context_window: None,
            },
            mew_protocol::ModelInfo {
                id: "deepseek/deepseek-v4-flash".into(),
                provider: "deepseek".into(),
                model: "deepseek-v4-flash".into(),
                display_name: None,
                description: None,
                thinking_variants: vec![],
                thinking_budget: None,
                thinking_always_on: false,
                context_window: None,
            },
        ],
    };
    app.apply_daemon_notification(&msg);

    assert!(app.thinking_budget.contains_key("qwen/qwen3.8-max"));
    assert!(!app.thinking_budget.contains_key("deepseek-v4-flash"));
    let budget = &app.thinking_budget["qwen/qwen3.8-max"];
    assert_eq!(
        (budget.min, budget.max, budget.step, budget.default),
        (0, 262_144, 1024, 131_072)
    );
}

#[test]
fn test_ctrl_1_maps_to_environment_toggle() {
    use crate::events::Action;
    let mut app = App::new();
    let key = crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('1'),
        crossterm::event::KeyModifiers::CONTROL,
    );
    let action = crate::events::handle_key_event(&mut app, key);
    assert!(matches!(action, Some(Action::ToggleSidebarEnvironment)));
}

#[test]
fn test_environment_toggle_first_press_expands() {
    // Environment defaults to collapsed, so the first toggle must expand
    // it (regression guard: the toggle must know the section's default).
    let mut app = App::new();
    assert!(App::sidebar_default_collapsed("environment"));
    app.toggle_sidebar_section("environment");
    assert_eq!(app.sidebar_collapsed.get("environment"), Some(&false));
    app.toggle_sidebar_section("environment");
    assert_eq!(app.sidebar_collapsed.get("environment"), Some(&true));
}

#[test]
fn test_reasoning_without_text_is_not_rendered() {
    // Responses Lite reasoning arrives as opaque `encrypted_content` with no
    // readable summary (`"summary": []`). There is nothing to show, so the
    // block is skipped entirely rather than rendering an empty "thinking"
    // header (which used to read "0 lines" / "1 lines").
    use mew_message::{PartBase, ReasoningPart};

    let mut h = crate::harness::Harness::new(80, 24);
    let part_id = ulid::Ulid::new();
    h.agent(AgentEvent::Provider(ProviderEvent::PartStart {
        part: Part::Reasoning(ReasoningPart {
            base: PartBase {
                id: part_id,
                message_id: ulid::Ulid::new(),
                session_id: ulid::Ulid::new(),
            },
            text: String::new(),
            signature: None,
            encrypted_content: Some("gAAAAABopaque".into()),
            provider_item_id: Some("rs_1".into()),
        }),
    }));
    h.agent(AgentEvent::Provider(ProviderEvent::PartEnd { part_id }));

    let rendered = h.render();
    assert!(
        !rendered.contains("thinking"),
        "encrypted-only trace must not render a header:\n{rendered}"
    );
    assert!(
        !rendered.contains("trace"),
        "encrypted-only trace must not render a count:\n{rendered}"
    );
}

#[test]
fn test_reasoning_header_labels_a_single_trace() {
    // Streaming auto-expands the block; collapse it to see the count header.
    let mut h = crate::harness::Harness::new(80, 24);
    h.say_reasoning("one line of thought");
    h.render(); // populates reasoning_header_rows for the toggle
    h.app.toggle_reasoning_expanded();
    let rendered = h.render();
    assert!(
        rendered.contains("1 trace"),
        "expected a singular trace label:\n{rendered}"
    );
    assert!(
        !rendered.contains("1 lines"),
        "the old unpluralised label must be gone:\n{rendered}"
    );
}

#[test]
fn test_reasoning_header_pluralises_traces() {
    let mut h = crate::harness::Harness::new(80, 24);
    h.say_reasoning("first\nsecond\nthird");
    h.render();
    h.app.toggle_reasoning_expanded();
    let rendered = h.render();
    assert!(
        rendered.contains("3 traces"),
        "expected the plural form:\n{rendered}"
    );
}

#[test]
fn test_reasoning_summary_with_encrypted_content_is_rendered() {
    // A trace can arrive both encrypted *and* with a readable summary
    // (`"summary": [{...}]`). The ciphertext is opaque, but the summary is
    // not, so the block must still render and show it.
    use mew_message::{PartBase, ReasoningPart};

    let mut h = crate::harness::Harness::new(80, 24);
    let part_id = ulid::Ulid::new();
    h.agent(AgentEvent::Provider(ProviderEvent::PartStart {
        part: Part::Reasoning(ReasoningPart {
            base: PartBase {
                id: part_id,
                message_id: ulid::Ulid::new(),
                session_id: ulid::Ulid::new(),
            },
            text: "checking the date".into(),
            signature: None,
            encrypted_content: Some("gAAAAABopaque".into()),
            provider_item_id: Some("rs_2".into()),
        }),
    }));
    h.agent(AgentEvent::Provider(ProviderEvent::PartEnd { part_id }));

    // PartStart expands the block, so the summary text is visible too.
    let rendered = h.render();
    assert!(
        rendered.contains("thinking"),
        "a trace with a summary must render a header:\n{rendered}"
    );
    assert!(
        rendered.contains("checking the date"),
        "the summary text must be visible:\n{rendered}"
    );
}

#[test]
fn daemon_message_end_keeps_turn_busy() {
    let mut app = App::new();
    app.daemon_mode = true;
    app.streaming = true;
    app.queued_messages = vec!["next".into()];

    // Responses tool calls report Stop; the agent can still execute tools
    // or continue after a text-only response.
    for finish in [mew_message::Finish::Stop, mew_message::Finish::ToolUse] {
        app.handle_agent_event(mew_agent::AgentEvent::Provider(
            mew_provider::ProviderEvent::MessageEnd {
                finish,
                usage: mew_message::Tokens::default(),
                cost: 0.0,
            },
        ));
        assert!(app.streaming);
        assert!(!app.pending_queued_send);
    }
}

#[test]
fn daemon_error_waits_for_turn_shutdown() {
    let mut app = App::new();
    app.daemon_mode = true;
    app.streaming = true;
    app.cancelling = true;
    app.handle_agent_event(mew_agent::AgentEvent::Error("aborted".into()));
    assert!(app.streaming);
    assert!(app.cancelling);
}

#[test]
fn finishing_turn_releases_queue_and_clears_busy_state() {
    let mut app = App::new();
    app.daemon_mode = true;
    app.streaming = true;
    app.cancelling = true;
    app.retry_status = Some("retrying".into());
    app.esc_cancel_pending = Some(std::time::Instant::now());
    app.ctrl_c_quit_pending = Some(std::time::Instant::now());
    app.queued_messages = vec!["first".into(), "second".into()];

    // No visible provider parts are required to keep the turn busy or end it.
    app.finish_turn();
    assert!(!app.streaming);
    assert!(!app.cancelling);
    assert!(app.retry_status.is_none());
    assert!(app.esc_cancel_pending.is_none());
    assert!(app.ctrl_c_quit_pending.is_none());
    assert!(app.pending_queued_send);
    assert_eq!(app.pop_queued_message().as_deref(), Some("first"));
    assert_eq!(app.pop_queued_message().as_deref(), Some("second"));
    app.finish_turn();
    assert!(!app.pending_queued_send);
}

#[test]
fn daemon_provider_error_keeps_turn_busy() {
    let mut app = App::new();
    app.daemon_mode = true;
    app.streaming = true;
    app.queued_messages = vec!["next".into()];
    app.handle_agent_event(mew_agent::AgentEvent::Provider(
        mew_provider::ProviderEvent::Error(mew_message::MessageError {
            kind: mew_message::ErrorKind::ProviderApi,
            message: "failed".into(),
        }),
    ));
    assert!(app.streaming);
    assert!(!app.pending_queued_send);
    app.finish_turn();
    assert!(!app.streaming);
    assert!(app.pending_queued_send);
}

#[test]
fn sidebar_job_failures_expire_and_restart_has_fresh_timing() {
    let mut app = App::new();
    app.handle_agent_event(AgentEvent::JobUpdate {
        job_id: "job".into(),
        command: "first command".into(),
        state: "failed".into(),
    });
    assert!(app.background_job_visible(&app.background_jobs[0]));
    app.background_jobs[0].finished_at = Some(Instant::now() - Duration::from_secs(181));
    assert!(!app.background_job_visible(&app.background_jobs[0]));
    app.background_jobs[0].started_at = Instant::now() - Duration::from_secs(500);
    app.handle_agent_event(AgentEvent::JobUpdate {
        job_id: "job".into(),
        command: "retry command".into(),
        state: "running".into(),
    });
    let job = &app.background_jobs[0];
    assert!(job.started_at.elapsed() < Duration::from_secs(1));
    assert!(job.finished_at.is_none());
    assert_eq!(job.command, "retry command");
    assert!(app.background_job_visible(job));
    app.handle_agent_event(AgentEvent::JobUpdate {
        job_id: "job".into(),
        command: "retry command".into(),
        state: "completed".into(),
    });
    assert!(!app.background_job_visible(&app.background_jobs[0]));
}

#[test]
fn sidebar_subagent_restart_replaces_terminal_run() {
    let mut app = App::new();
    for child in ["first", "second"] {
        app.handle_agent_event(AgentEvent::SubagentStart {
            parent_call_id: "task".into(),
            name: "researcher".into(),
            child_session_id: child.into(),
            display_name: None,
        });
        if child == "first" {
            app.handle_agent_event(AgentEvent::SubagentStatus {
                parent_call_id: "task".into(),
                tool_name: "researcher".into(),
                message: "old progress".into(),
            });
            app.handle_agent_event(AgentEvent::SubagentEnd {
                parent_call_id: "task".into(),
                child_session_id: child.into(),
                outcome: mew_agent::SubagentOutcome::Failed {
                    reason: "failed".into(),
                },
                manifests: vec![],
            });
        }
    }
    assert_eq!(app.subagents.len(), 1);
    assert!(matches!(app.subagents[0].status, SubagentStatus::Running));
    assert!(app.subagents[0].finished_at.is_none());
    assert!(app.subagents[0].last_progress.is_none());
}

#[test]
fn child_question_shows_its_owner_and_escape_preserves_other_pending_questions() {
    let mut app = App::new();
    app.daemon_mode = true;
    app.status.session_id = "parent-session".into();
    app.push_synthetic_message("conversation".into());
    let (child_tx, mut child_rx) = tokio::sync::oneshot::channel();
    app.handle_daemon_required_action(
        "child-q".into(),
        AgentEvent::SubagentAskUser {
            source: mew_message::SubagentQuestionSource {
                parent_call_id: "task".into(),
                child_session_id: "child".into(),
                name: "worker".into(),
                display_name: Some("Curie".into()),
            },
            call_id: "ask".into(),
            questions: vec![AskUserQuestion {
                prompt: "which file?".into(),
                options: vec![],
            }],
            tx: child_tx,
        },
    );
    let (parent_tx, mut parent_rx) = tokio::sync::oneshot::channel();
    app.handle_daemon_required_action(
        "parent-q".into(),
        AgentEvent::AskUser {
            call_id: "parent-ask".into(),
            questions: vec![AskUserQuestion {
                prompt: "parent question".into(),
                options: vec![],
            }],
            tx: parent_tx,
        },
    );
    let backend = ratatui::backend::TestBackend::new(80, 24);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let rendered: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(
        rendered.contains("Curie (worker): which file?"),
        "{rendered}"
    );
    let action = crate::events::handle_key_event(
        &mut app,
        crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        ),
    );
    assert!(
        matches!(action, Some(crate::events::Action::CloseQuestion { session_id, request_id })
        if session_id == "parent-session" && request_id == "child-q"),
        "closing a child question must carry its explicit session and request"
    );
    assert!(matches!(
        child_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert!(matches!(
        parent_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    assert_eq!(app.daemon_request_id.as_deref(), Some("parent-q"));
    assert_eq!(app.user_question.as_ref().unwrap().call_id, "parent-ask");
    app.user_question.as_mut().unwrap().freeform_text = "answer".into();
    app.user_question_confirm();
    assert_eq!(parent_rx.try_recv().unwrap(), vec!["answer"]);

    let (parent_tx, mut parent_rx) = tokio::sync::oneshot::channel();
    app.handle_daemon_required_action(
        "next-parent-q".into(),
        AgentEvent::AskUser {
            call_id: "next-parent-ask".into(),
            questions: vec![AskUserQuestion {
                prompt: "continue?".into(),
                options: vec![],
            }],
            tx: parent_tx,
        },
    );
    let action = crate::events::handle_key_event(
        &mut app,
        crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        ),
    );
    assert!(matches!(action, Some(crate::events::Action::Cancel)));
    assert!(matches!(
        parent_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
}
#[test]
fn empty_job_polls_keep_rendered_content_and_refresh_terminal_metadata() {
    let mut h = crate::harness::Harness::new(128, 40);
    h.app.status.session_id = "owner".into();
    h.app.handle_agent_event(AgentEvent::JobUpdate {
        job_id: "job".into(),
        command: "cargo test".into(),
        state: "running".into(),
    });
    h.app.open_job("job".into());
    let now = std::time::Instant::now();
    let request = |app: &mut App, at| {
        let Some(crate::events::Action::ReadJobOutput { request_id, .. }) =
            app.take_activity_request(at)
        else {
            panic!("expected job output request");
        };
        request_id
    };
    let id = request(&mut h.app, now);
    let output = "cached row\n".repeat(1_000);
    let offset = output.len() as u64;
    h.app
        .apply_job_output("owner", "job", &id, 0, offset, &output, false, false);
    assert!(h.render().contains("cached row"));
    let cached_rows = h
        .app
        .activity_view
        .as_ref()
        .unwrap()
        .rendered
        .as_ref()
        .unwrap()
        .rows
        .as_ptr();

    for (tick, done) in [(1, false), (2, true)] {
        let id = request(&mut h.app, now + std::time::Duration::from_secs(tick));
        h.app
            .apply_job_output("owner", "job", &id, offset, offset, "", done, done);
        let cache = h
            .app
            .activity_view
            .as_ref()
            .unwrap()
            .rendered
            .as_ref()
            .expect("an empty poll must retain the rendered output");
        assert_eq!(cache.rows.as_ptr(), cached_rows);
        h.render();
    }
    h.app.handle_agent_event(AgentEvent::JobUpdate {
        job_id: "job".into(),
        command: "cargo test".into(),
        state: "completed".into(),
    });
    h.render();
    h.app.scroll_activity(crossterm::event::KeyCode::End);
    let frame = h.render();
    assert!(frame.contains("Job · Completed"), "{frame}");
    assert!(frame.contains("Output incomplete"), "{frame}");
    assert_eq!(
        h.app
            .activity_view
            .as_ref()
            .unwrap()
            .rendered
            .as_ref()
            .unwrap()
            .rows
            .as_ptr(),
        cached_rows
    );
}

#[test]
fn part_delta_survives_mid_turn_synthetic_message_and_non_empty_part_start_seeds_stream() {
    let mut app = App::new();
    let part_id = ulid::Ulid::new();
    let msg_id = ulid::Ulid::new();
    let session_id = ulid::Ulid::new();
    app.handle_agent_event(AgentEvent::Provider(ProviderEvent::PartStart {
        part: Part::Text(mew_message::TextPart {
            base: mew_message::PartBase {
                id: part_id,
                message_id: msg_id,
                session_id,
            },
            text: "Hello ".into(),
            synthetic: false,
        }),
    }));
    assert!(app.md_state.pending().is_some() || !app.md_state.committed().is_empty());

    // Simulate a mid-turn synthetic assistant message (e.g. /cost).
    app.push_synthetic_message("cost: $0.00".into());

    app.handle_agent_event(AgentEvent::Provider(ProviderEvent::PartDelta {
        part_id,
        field: "text",
        delta: "world".into(),
    }));
    let text = match &app.messages[0].parts[0] {
        Part::Text(tp) => tp.text.as_str(),
        other => panic!("expected text part, got {other:?}"),
    };
    assert_eq!(text, "Hello world");
}

#[test]
fn ensure_chat_rendered_caches_idle_second_frame() {
    let mut app = App::new();
    app.push_user("hello".into(), Vec::new());
    app.chat_dirty = None;
    app.ensure_chat_rendered(60, 62, 24);
    let first = app.render_count;
    app.ensure_chat_rendered(60, 62, 24);
    assert_eq!(app.render_count, first);
}
