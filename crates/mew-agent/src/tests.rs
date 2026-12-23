use async_trait::async_trait;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;

use mew_hooks::NopDispatcher;
use mew_hooks::ToolOutput;

use mew_message::{
    Finish, Message, Part, PartBase, Role, TextPart, Time, Tokens, ToolCallPart, ToolResultPart,
    ToolState, ToolStateCompleted, ToolStatePending, ToolTime,
};
use mew_provider::{EventStream, Provider, ProviderError, ProviderEvent, Request};
use mew_provider_fake::FakeProvider;
use mew_tools::tools::flag_important::{FlagMode, FlaggedFile};
use mew_tools::{Sensitivity, Tool, ToolCtx};

use crate::Agent;
use crate::AgentEvent;

#[tokio::test]
async fn code_mode_keeps_persona_allowed_tools_accessible_through_python() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "py",
            serde_json::json!({"source":"text(tools.echo({'input':'hello'})['output'])"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::echo::Echo)],
        None,
    );
    agent.code_mode.mode = Some(mew_config::CodeMode::Full);
    agent.code_mode.isolated = false;
    agent.active_tool_names = Some(std::collections::HashSet::from(["echo".into()]));
    let mut events = agent.run("run".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
        }
    }
    assert_eq!(provider.captured.lock().unwrap()[0].tools[0].name, "python");
    let messages = agent.messages.lock().await;
    assert!(messages.iter().flat_map(|m| &m.parts).any(|part| matches!(part,
        Part::ToolCall(call) if call.call_id == "py" && call.state.output().is_some_and(|out| out.contains("hello"))
    )));
}

#[tokio::test]
async fn an_explicit_exit_tool_denial_beats_the_contract_exemption() {
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "done",
    )]));
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::exit_tool::ExitTool)],
        None,
    );
    assert!(agent.tool_available("exit_tool"));
    agent.denied_tool_names = std::collections::HashSet::from(["exit_tool".to_string()]);
    assert!(
        !agent.tool_available("exit_tool"),
        "an explicit denial must still remove exit_tool"
    );
}

#[tokio::test]
async fn code_mode_without_python_keeps_the_terminal_tool_visible() {
    // `tools: []` is the established "no tools" idiom, which disables python.
    // In code mode that must not leave the model with an empty tool list, or a
    // subagent cannot satisfy the contract's exit_tool requirement.
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "done",
    )]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::exit_tool::ExitTool)],
        None,
    );
    agent.code_mode.mode = Some(mew_config::CodeMode::Full);
    agent.active_tool_names = Some(std::collections::HashSet::new());
    assert!(
        !agent.python_available(),
        "an empty allowlist disables python"
    );
    let mut events = agent.run("run".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
        }
    }
    let captured = provider.captured.lock().unwrap();
    let names: Vec<&str> = captured[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["exit_tool"], "code mode fell back to no tools");
}

#[tokio::test]
async fn code_mode_keeps_the_exit_tool_accessible_through_python() {
    // A restricted subagent def can only reach its tools through python, and
    // `exit_tool` is part of the contract, so it must not be filtered out.
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "py",
            serde_json::json!({"source":"text(tools.exit_tool({'final_answer':'report'})['output'])"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::exit_tool::ExitTool)],
        None,
    );
    agent.code_mode.mode = Some(mew_config::CodeMode::Full);
    agent.code_mode.isolated = false;
    agent.active_tool_names = Some(std::collections::HashSet::from(["read".into()]));
    let mut events = agent.run("run".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
        }
    }
    let messages = agent.messages.lock().await;
    assert!(
        messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(|part| matches!(part,
                Part::ToolCall(call) if call.call_id == "py"
                    && call.state.output().is_some_and(|out| out.contains("report"))
            )),
        "exit_tool must be callable through python despite the allowlist"
    );
}

#[tokio::test]
async fn code_mode_exposes_one_tool_and_keeps_python_state_between_calls() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call("python", "py1", serde_json::json!({"source":"saved = 41"})),
        FakeProvider::tool_call(
            "python",
            "py2",
            serde_json::json!({"source":"text(saved + 1)"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::echo::Echo)],
        None,
    );
    agent.code_mode = mew_config::CodeModeConfig {
        mode: Some(mew_config::CodeMode::Full),
        isolated: false,
        ..Default::default()
    };
    let mut events = agent.run("calculate".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
        }
    }
    {
        let requests = provider.captured.lock().unwrap();
        assert_eq!(
            requests[0]
                .tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            vec!["python"]
        );
        assert!(requests[0]
            .system
            .contains("tools.read({\"path\": \"file.txt\"})"));
        assert!(requests[0].system.contains("60 minutes of inactivity"));
        assert!(requests[0].system.contains("idle worker limit"));
    }
    let messages = agent.messages.lock().await;
    let outputs: Vec<_> = messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|part| match part {
            Part::ToolCall(call) if call.call_id == "py2" => call.state.output(),
            _ => None,
        })
        .collect();
    assert_eq!(outputs, vec!["42\n"]);
}

#[tokio::test]
async fn automatic_plan_flag_is_ready_before_immediate_compaction() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.md");
    std::fs::write(&plan, "plan survives the first request").unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "done",
    )]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    agent.plan_path = Some(plan);
    agent.keep_turns = 1;
    agent.compaction_summarize_with_llm = false;
    agent
        .append_message(context_message(Role::User, "old".into()))
        .await;
    agent.force_compact().await;
    let mut events = agent.run("continue".into());
    while events.recv().await.is_some() {}
    let requests = provider.captured.lock().unwrap();
    assert!(requests[0].messages.iter().any(|message| message.parts.iter().any(|part| matches!(part, Part::Text(text) if text.text.contains("plan survives the first request")))));
}

#[tokio::test]
async fn python_nested_flag_is_durable() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("plan.md"), "plan").unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let flags = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let parent_flags = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let shared_tool = Arc::new(mew_tools::tools::flag_important::FlagImportant::new());
    let mut parent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![shared_tool.clone()],
        None,
    );
    parent.flagged_files = parent_flags.clone();
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "py",
            serde_json::json!({"source": "text(tools.flag_important({'path':'plan.md'}))"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        Some(writer),
        vec![shared_tool],
        None,
    );
    agent.flagged_files = flags;
    agent.cwd = directory.path().to_path_buf();
    agent.code_mode.mode = Some(mew_config::CodeMode::Full);
    let mut events = agent.run("flag the plan".into());
    let mut reported = false;
    while let Some(event) = events.recv().await {
        match event {
            AgentEvent::PermissionRequest { tx, .. } => {
                tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
            }
            AgentEvent::FlaggedFilesChanged { files } => {
                reported |= files.iter().any(|file| file.path.ends_with("plan.md"));
            }
            _ => {}
        }
    }
    assert!(reported, "nested flag changes must be visible to clients");
    let stored = mew_tools::tools::flag_important::load_flagged_files(
        &directory.path().join(&id).join("flagged-files.json"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].path, directory.path().join("plan.md"));
    assert!(
        parent_flags.lock().await.is_empty(),
        "a shared child tool must not mutate parent flags"
    );
    assert_eq!(agent.flagged_files.lock().await.len(), 1);
}

#[tokio::test]
async fn code_mode_dispatches_nested_tools_with_their_permission() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "py",
            serde_json::json!({"source":"result = tools.echo({'input':'hello'})\ntext(result['error'])"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(EchoTool::mutating())],
        None,
    );
    agent.code_mode = mew_config::CodeModeConfig {
        mode: Some(mew_config::CodeMode::Full),
        isolated: false,
        ..Default::default()
    };
    let mut events = agent.run("run".into());
    let mut permissions = Vec::new();
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { call, tx } = event {
            permissions.push(call.tool_name.clone());
            let decision = if call.tool_name == "echo" {
                mew_hooks::PermissionDecision::Deny
            } else {
                mew_hooks::PermissionDecision::AllowOnce
            };
            tx.send(decision).unwrap();
        }
    }
    assert_eq!(permissions, vec!["python", "echo"]);
    let messages = agent.messages.lock().await;
    assert!(messages
        .iter()
        .flat_map(|m| &m.parts)
        .any(|part| match part {
            Part::ToolCall(call) if call.call_id == "py" => call
                .state
                .output()
                .is_some_and(|s| s.contains("permission denied")),
            _ => false,
        }));
}

#[test]
fn code_mode_follows_the_selected_provider_and_model() {
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.code_mode.mode = Some(mew_config::CodeMode::Off);
    agent
        .code_mode
        .models
        .insert("codex/gpt-6-luna".into(), mew_config::CodeMode::Full);
    agent.set_model_info("gpt-6-luna", "codex");
    assert!(agent.uses_code_mode());
    agent.set_model_info("gpt-6-luna", "another");
    assert!(!agent.uses_code_mode());
    agent.set_model_info("other", "codex");
    assert!(!agent.uses_code_mode());
}

#[test]
fn deepseek_models_default_to_code_mode_across_providers() {
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    for (provider, model) in [
        ("deepseek", "deepseek-chat"),
        ("deepseek", "deepseek-reasoner"),
        ("opencode-go", "deepseek-v4.1-flash"),
        ("opencode-zen", "deepseek-v4.1-flash-free"),
        ("openrouter", "deepseek/deepseek-r1"),
        ("together", "deepseek-ai/DeepSeek-V3"),
    ] {
        agent.set_model_info(model, provider);
        assert!(agent.uses_code_mode(), "{provider}/{model}");
    }
    for (provider, model) in [
        ("opencode-go", "glm-5.3-flash"),
        ("deepseek", "other-model"),
        ("other", "not-deepseek-v4"),
        ("other", "deepseeker-v4"),
    ] {
        agent.set_model_info(model, provider);
        assert!(!agent.uses_code_mode(), "{provider}/{model}");
    }
}

#[test]
fn gemini_models_default_to_code_mode_across_providers() {
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    for (provider, model) in [
        ("google", "gemini-2.5-pro"),
        ("openrouter", "google/gemini-2.5-flash"),
        ("antigravity", "gemini-4-neon"),
        ("opencode", "gemini-4-hydrogen"),
        ("vertex", "Gemini-3-Pro"),
    ] {
        agent.set_model_info(model, provider);
        assert!(agent.uses_code_mode(), "{provider}/{model}");
    }
    for (provider, model) in [("other", "not-gemini-2.5"), ("other", "geminix-1")] {
        agent.set_model_info(model, provider);
        assert!(!agent.uses_code_mode(), "{provider}/{model}");
    }
    agent.set_model_info("gemini-2.5-pro", "google");
    agent.code_mode.mode = Some(mew_config::CodeMode::Off);
    assert!(!agent.uses_code_mode());
}

#[test]
fn deepseek_default_yields_to_explicit_model_and_global_settings() {
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.set_model_info("deepseek-v4.1-flash", "opencode-go");
    agent.code_mode.mode = Some(mew_config::CodeMode::Off);
    assert!(!agent.uses_code_mode());
    agent.code_mode.models.insert(
        "opencode-go/deepseek-v4.1-flash".into(),
        mew_config::CodeMode::Full,
    );
    assert!(agent.uses_code_mode());
    agent.code_mode.mode = Some(mew_config::CodeMode::Full);
    agent.code_mode.models.insert(
        "opencode-go/deepseek-v4.1-flash".into(),
        mew_config::CodeMode::Off,
    );
    assert!(!agent.uses_code_mode());
}

#[tokio::test]
async fn deepseek_default_executes_nested_tools_through_python() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "py",
            serde_json::json!({"source":"text(tools.echo({'input':'hello'})['output'])"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::echo::Echo)],
        None,
    );
    agent.set_model_info("deepseek-v4.1-flash", "opencode-go");
    agent.code_mode.isolated = false;
    let mut events = agent.run("run".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
        }
    }
    assert_eq!(provider.captured.lock().unwrap()[0].tools[0].name, "python");
    let messages = agent.messages.lock().await;
    assert!(messages.iter().flat_map(|m| &m.parts).any(|part| matches!(part,
        Part::ToolCall(call) if call.call_id == "py" && call.state.output().is_some_and(|out| out.contains("hello"))
    )));
    let nested = messages
        .iter()
        .filter_map(|message| message.assistant.as_ref())
        .flat_map(|meta| &meta.nested_tool_calls)
        .next()
        .unwrap();
    assert!(serde_json::to_value(nested).unwrap()["output_bytes"]
        .as_u64()
        .is_some_and(|size| size >= 5));
}

#[test]
fn codex_catalog_preference_yields_to_explicit_model_and_global_settings() {
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.codex_code_mode_models =
        Arc::new(std::collections::HashSet::from(["gpt-6-luna".to_string()]));
    agent.set_model_info("gpt-6-luna", "codex");
    assert!(agent.uses_code_mode());
    agent.set_model_info("gpt-6-luna", "other");
    assert!(!agent.uses_code_mode());
    agent.set_model_info("unknown", "codex");
    assert!(!agent.uses_code_mode());
    agent.set_model_info("gpt-6-luna", "codex");
    agent.code_mode.mode = Some(mew_config::CodeMode::Off);
    assert!(!agent.uses_code_mode());
    agent
        .code_mode
        .models
        .insert("codex/gpt-6-luna".into(), mew_config::CodeMode::Full);
    assert!(agent.uses_code_mode());
    agent.code_mode.mode = Some(mew_config::CodeMode::Full);
    agent
        .code_mode
        .models
        .insert("codex/gpt-6-luna".into(), mew_config::CodeMode::Off);
    assert!(!agent.uses_code_mode());
}

#[tokio::test]
async fn code_mode_rejects_direct_tool_calls_from_the_provider() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call("echo", "direct", serde_json::json!({"input":"hello"})),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::echo::Echo)],
        None,
    );
    agent.code_mode.mode = Some(mew_config::CodeMode::Full);
    let mut events = agent.run("run".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
        }
    }
    let messages = agent.messages.lock().await;
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part,
        Part::ToolCall(call) if call.call_id == "direct" && matches!(&call.state, ToolState::Error(state) if state.error.contains("code mode"))
    )));
}

#[tokio::test]
async fn code_mode_denied_nested_write_does_not_touch_the_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "py",
            serde_json::json!({"source":"r=tools.write({'path':'blocked.txt','content':'synthetic-secret'})\ntext(r['error'])"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::write::Write)],
        None,
    );
    agent.cwd = directory.path().to_path_buf();
    agent.workspace_roots = vec![directory.path().to_path_buf()];
    agent.secrets = Arc::new(mew_tools::SecretSet {
        words: vec!["synthetic-secret".into()],
        globs: vec![],
    });
    agent.code_mode = mew_config::CodeModeConfig {
        mode: Some(mew_config::CodeMode::Full),
        isolated: false,
        ..Default::default()
    };
    let mut events = agent.run("write".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { call, tx } = event {
            let decision = if call.tool_name == "write" {
                mew_hooks::PermissionDecision::Deny
            } else {
                mew_hooks::PermissionDecision::AllowOnce
            };
            tx.send(decision).unwrap();
        }
    }
    assert!(!directory.path().join("blocked.txt").exists());
    let messages = agent.messages.lock().await;
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part,
        Part::ToolCall(call) if call.call_id == "py" && call.state.output().is_some_and(|output| output.contains("permission denied"))
    )));
    let nested = messages
        .iter()
        .filter_map(|message| message.assistant.as_ref())
        .map(|meta| serde_json::to_value(meta).unwrap())
        .find_map(|meta| meta.get("nested_tool_calls").cloned())
        .expect("nested call should be saved with the assistant message");
    assert_eq!(nested[0]["parent_call_id"], "py");
    assert_eq!(nested[0]["tool_name"], "write");
    assert_eq!(nested[0]["input"]["path"], "blocked.txt");
    assert_eq!(nested[0]["input"]["content"], "[REDACTED]");
    assert_eq!(nested[0]["status"], "error");
    assert!(nested[0]["error"].as_str().unwrap().contains("denied"));
    assert!(!provider
        .captured
        .lock()
        .unwrap()
        .iter()
        .flat_map(|request| &request.messages)
        .flat_map(|message| &message.parts)
        .any(|part| matches!(part, Part::ToolCall(call) if call.tool_name == "write")));
}

#[tokio::test]
async fn failed_python_cell_retains_completed_nested_call() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "py",
            serde_json::json!({
                "source":"tools.echo({'input':'hello'})\nraise ValueError('cell failed')"
            }),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::echo::Echo)],
        None,
    );
    agent.code_mode.mode = Some(mew_config::CodeMode::Full);
    agent.code_mode.isolated = false;
    let mut events = agent.run("run".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
        }
    }
    let messages = agent.messages.lock().await;
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part,
        Part::ToolCall(call) if call.call_id == "py" && matches!(&call.state, ToolState::Error(error) if error.error.contains("cell failed"))
    )));
    let call = messages
        .iter()
        .filter_map(|message| message.assistant.as_ref())
        .flat_map(|meta| &meta.nested_tool_calls)
        .next()
        .unwrap();
    assert_eq!(call.tool_name, "echo");
    assert_eq!(call.status, mew_message::NestedToolStatus::Completed);
}

#[tokio::test]
async fn code_mode_can_emit_an_image_from_a_nested_tool() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("image.png"), b"image bytes").unwrap();
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "py",
            serde_json::json!({"source":"r = tools.read({'path':'image.png'})\nemit_image(r['images'][0])"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::read::Read)],
        None,
    );
    agent.cwd = directory.path().to_path_buf();
    agent.workspace_roots = vec![directory.path().to_path_buf()];
    agent.supports_vision = true;
    agent.code_mode = mew_config::CodeModeConfig {
        mode: Some(mew_config::CodeMode::Full),
        isolated: false,
        ..Default::default()
    };
    let mut events = agent.run("view image".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
        }
    }
    let messages = agent.messages.lock().await;
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part,
        Part::ToolCall(call) if call.call_id == "py" && matches!(&call.state, ToolState::Completed(state) if state.images.len() == 1 && state.images[0].mime == "image/png" && state.images[0].data == "aW1hZ2UgYnl0ZXM=")
    )));
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_during_python_startup_stops_the_turn_promptly() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let interpreter = directory.path().join("slow-python");
    std::fs::write(&interpreter, "#!/bin/sh\nexec /bin/sleep 10\n").unwrap();
    std::fs::set_permissions(&interpreter, std::fs::Permissions::from_mode(0o700)).unwrap();
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::tool_call(
        "python",
        "py",
        serde_json::json!({"source":"text('hello')"}),
    )]));
    let mut agent = Agent::new(provider, Arc::new(NopDispatcher), None, vec![], None);
    agent.code_mode = mew_config::CodeModeConfig {
        mode: Some(mew_config::CodeMode::Full),
        isolated: false,
        python: Some(interpreter),
        ..Default::default()
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let mut events = agent.run_with_parts("run".into(), vec![], Some(cancel.clone()));
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
            break;
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    cancel.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while events.recv().await.is_some() {}
    })
    .await
    .expect("cancellation did not stop Python startup");
}

#[tokio::test]
async fn code_mode_restarts_after_the_worker_disconnects_during_a_tool_call() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "first",
            serde_json::json!({"source":"import os\nos.close(0)\ntools.echo({'input':'hello'})"}),
        ),
        FakeProvider::tool_call(
            "python",
            "second",
            serde_json::json!({"source":"text('restarted')"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::echo::Echo)],
        None,
    );
    agent.code_mode = mew_config::CodeModeConfig {
        mode: Some(mew_config::CodeMode::Full),
        isolated: false,
        ..Default::default()
    };
    let mut events = agent.run("run".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
        }
    }
    let messages = agent.messages.lock().await;
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part,
        Part::ToolCall(call) if call.call_id == "second" && call.state.output() == Some("restarted\n")
    )));
}

#[tokio::test]
async fn code_mode_routes_questions_and_todos_through_the_agent() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "py",
            serde_json::json!({"source":"tools.todo_create({'todos':[{'content':'test'}]})\nr=tools.ask_user_question({'questions':[{'prompt':'pick','options':[{'label':'a','description':''},{'label':'b','description':''}]}]})\ntext(r['output'])"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        None,
        vec![
            Arc::new(mew_tools::tools::todo::TodoCreate),
            Arc::new(mew_tools::tools::ask_user::AskUser),
        ],
        None,
    );
    agent.code_mode = mew_config::CodeModeConfig {
        mode: Some(mew_config::CodeMode::Full),
        isolated: false,
        ..Default::default()
    };
    let mut events = agent.run("ask".into());
    let mut saw_todo = false;
    let mut saw_question = false;
    while let Some(event) = events.recv().await {
        match event {
            AgentEvent::PermissionRequest { tx, .. } => {
                tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
            }
            AgentEvent::AskUser { questions, tx, .. } => {
                saw_question = true;
                assert_eq!(questions[0].prompt, "pick");
                tx.send(vec!["a".into()]).unwrap();
            }
            AgentEvent::TodosUpdated { .. } => saw_todo = true,
            _ => {}
        }
    }
    assert!(saw_todo && saw_question);
    let messages = agent.messages.lock().await;
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part,
        Part::ToolCall(call) if call.call_id == "py" && call.state.output().is_some_and(|output| output.contains("a"))
    )));
}

#[test]
fn agent_clones_share_pending_browser_registration_and_revocation() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(Vec::new())),
        Arc::new(NopDispatcher),
        None,
        Vec::new(),
        None,
    );
    let preparation = agent.browser_access.register(
        "desktop",
        mew_tools::browser::BrowserTarget {
            page_instance: "page-a".into(),
            cdp_endpoint: "http://127.0.0.1:9223".into(),
            target_id: "0123456789ABCDEF0123456789ABCDEF".into(),
            focus_url: None,
        },
    );
    assert!(agent.clone().browser_access.revoke("desktop", "page-a"));
    assert!(!agent.browser_access.is_available());
    drop(preparation);
}

// ------------------------------------------------------------------
// Fakes
// ------------------------------------------------------------------

/// A fake provider that returns a different script on each call.
struct StatefulFakeProvider {
    scripts: StdMutex<Vec<Vec<mew_provider::ProviderEvent>>>,
}

impl StatefulFakeProvider {
    fn new(scripts: Vec<Vec<mew_provider::ProviderEvent>>) -> Self {
        Self {
            scripts: StdMutex::new(scripts),
        }
    }
}

#[async_trait]
impl Provider for StatefulFakeProvider {
    fn name(&self) -> &str {
        "stateful-fake"
    }

    async fn stream(&self, _req: Request) -> Result<EventStream, ProviderError> {
        let script = self.scripts.lock().unwrap().remove(0);
        let stream = futures::stream::iter(script);
        Ok(Box::pin(stream))
    }
}

/// A provider that captures every request's full state (messages + params)
/// and replays a list of scripts in order. Each `stream()` call pops the
/// next script; once the queue is empty, the provider replays the last
/// one forever (useful when the agent loops more turns than scripts
/// you provided). Captures `Request` for inspection.
struct CapturingProvider {
    captured: StdMutex<Vec<Request>>,
    scripts: StdMutex<Vec<Vec<mew_provider::ProviderEvent>>>,
}

impl CapturingProvider {
    fn new(scripts: Vec<Vec<mew_provider::ProviderEvent>>) -> Self {
        Self {
            captured: StdMutex::new(Vec::new()),
            scripts: StdMutex::new(scripts),
        }
    }
}

#[async_trait]
impl Provider for CapturingProvider {
    fn name(&self) -> &str {
        "capturing"
    }

    async fn stream(&self, req: Request) -> Result<EventStream, ProviderError> {
        self.captured.lock().unwrap().push(req.clone());
        let script = {
            let mut scripts = self.scripts.lock().unwrap();
            if scripts.is_empty() {
                Vec::new()
            } else {
                scripts.remove(0)
            }
        };
        Ok(Box::pin(futures::stream::iter(script)))
    }
}

struct ReplayBudgetProvider {
    captured: StdMutex<Vec<Request>>,
    max_bytes: usize,
}

#[async_trait]
impl Provider for ReplayBudgetProvider {
    fn name(&self) -> &str {
        "replay-budget-test"
    }

    async fn replay_budget(&self, req: &Request) -> Result<Option<(usize, usize)>, ProviderError> {
        Ok(Some((
            serde_json::to_vec(&req.messages).unwrap().len(),
            self.max_bytes,
        )))
    }

    async fn stream(&self, req: Request) -> Result<EventStream, ProviderError> {
        self.captured.lock().unwrap().push(req);
        Ok(Box::pin(futures::stream::iter(
            FakeProvider::text_response("ok"),
        )))
    }
}

#[tokio::test]
async fn unknown_context_compacts_history_for_provider_replay_budget() {
    let provider = Arc::new(ReplayBudgetProvider {
        captured: StdMutex::new(vec![]),
        max_bytes: 2_000,
    });
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 0;
    agent.keep_turns = 8;
    agent.compaction_summarize_with_llm = false;
    agent
        .load_messages(vec![
            context_message(Role::User, "old".into()),
            context_message(Role::Assistant, "x".repeat(6_000)),
        ])
        .await;
    let mut events = agent.run("latest request".into());
    while events.recv().await.is_some() {}
    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert!(serde_json::to_vec(&captured[0].messages).unwrap().len() <= provider.max_bytes);
    assert!(captured[0].messages.iter().any(|message| message
        .parts
        .iter()
        .any(|part| matches!(part, Part::Text(text) if text.text == "latest request"))));
    assert!(captured[0].messages.iter().any(|message| message
        .parts
        .iter()
        .any(|part| matches!(part, Part::Compaction(_)))));
}

#[tokio::test]
async fn latest_message_that_exceeds_replay_budget_is_rejected_without_provider_call() {
    let provider = Arc::new(ReplayBudgetProvider {
        captured: StdMutex::new(vec![]),
        max_bytes: 2_000,
    });
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 0;
    let mut events = agent.run("x".repeat(6_000));
    let mut error = None;
    while let Some(event) = events.recv().await {
        if let AgentEvent::Error(message) = event {
            error = Some(message);
        }
    }
    assert!(error
        .as_deref()
        .is_some_and(|message| message.contains("replay") && message.contains("limit")));
    assert!(provider.captured.lock().unwrap().is_empty());
    assert_eq!(agent.messages.lock().await.len(), 1);
}

#[tokio::test]
async fn replay_budget_compaction_preserves_configured_recent_messages_when_they_fit() {
    let provider = Arc::new(ReplayBudgetProvider {
        captured: StdMutex::new(vec![]),
        max_bytes: 3_000,
    });
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 0;
    agent.keep_turns = 3;
    agent.compaction_summarize_with_llm = false;
    agent
        .load_messages(vec![
            context_message(Role::User, "old".into()),
            context_message(Role::Assistant, "x".repeat(6_000)),
            context_message(Role::User, "recent question".into()),
            context_message(Role::Assistant, "recent answer".into()),
        ])
        .await;
    let mut events = agent.run("latest request".into());
    while events.recv().await.is_some() {}
    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    for expected in ["recent question", "recent answer", "latest request"] {
        assert!(
            captured[0].messages.iter().any(|message| message
                .parts
                .iter()
                .any(|part| matches!(part, Part::Text(text) if text.text == expected))),
            "missing {expected}"
        );
    }
}

#[tokio::test]
async fn replay_budget_uses_smaller_tail_only_when_configured_tail_does_not_fit() {
    let provider = Arc::new(ReplayBudgetProvider {
        captured: StdMutex::new(vec![]),
        max_bytes: 3_000,
    });
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 0;
    agent.keep_turns = 3;
    agent.compaction_summarize_with_llm = false;
    agent
        .load_messages(vec![
            context_message(Role::User, "old".into()),
            context_message(Role::Assistant, "old text".repeat(500)),
            context_message(Role::User, "recent question".into()),
            context_message(Role::Assistant, "recent text".repeat(500)),
        ])
        .await;
    let mut events = agent.run("latest request".into());
    while events.recv().await.is_some() {}
    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert!(serde_json::to_vec(&captured[0].messages).unwrap().len() <= provider.max_bytes);
    assert!(captured[0].messages.iter().any(|message| message
        .parts
        .iter()
        .any(|part| matches!(part, Part::Text(text) if text.text == "latest request"))));
    assert!(!captured[0].messages.iter().any(|message| message
        .parts
        .iter()
        .any(|part| matches!(part, Part::Text(text) if text.text.contains("recent text")))));
}

struct ScaleSwitchingReplayProvider {
    captured: StdMutex<Vec<Request>>,
    text_limit: usize,
    frame_limit: usize,
}

#[async_trait]
impl Provider for ScaleSwitchingReplayProvider {
    fn name(&self) -> &str {
        "scale-switching-replay-test"
    }

    async fn replay_budget(&self, req: &Request) -> Result<Option<(usize, usize)>, ProviderError> {
        let mut text_bytes = 0usize;
        let mut attachment_bytes = 0usize;
        for message in &req.messages {
            for part in &message.parts {
                match part {
                    Part::Text(text) => text_bytes += text.text.len(),
                    Part::ToolCall(call) => {
                        if let ToolState::Completed(completed) = &call.state {
                            text_bytes += completed.output.len();
                            for image in &completed.images {
                                text_bytes += image.data.len();
                            }
                        }
                    }
                    Part::File(file) if message.role == Role::User => {
                        attachment_bytes += file.url.len();
                    }
                    _ => {}
                }
            }
        }
        let frame_bytes = text_bytes + attachment_bytes;
        if (text_bytes as u128) * (self.frame_limit as u128)
            >= (frame_bytes as u128) * (self.text_limit as u128)
        {
            Ok(Some((text_bytes, self.text_limit)))
        } else {
            Ok(Some((frame_bytes, self.frame_limit)))
        }
    }

    async fn stream(&self, req: Request) -> Result<EventStream, ProviderError> {
        self.captured.lock().unwrap().push(req);
        Ok(Box::pin(futures::stream::iter(
            FakeProvider::text_response("ok"),
        )))
    }
}

#[tokio::test]
async fn replay_budget_compaction_accepts_ratio_improvement_across_limit_scales() {
    let provider = Arc::new(ScaleSwitchingReplayProvider {
        captured: StdMutex::new(vec![]),
        text_limit: 2_000,
        frame_limit: 100_000,
    });
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 0;
    agent.keep_turns = 1;
    agent.compaction_summarize_with_llm = false;

    let call_msg_id = mew_message::MessageId::new();
    let result_msg_id = mew_message::MessageId::new();
    let old_call = ToolCallPart {
        base: PartBase {
            id: ulid::Ulid::new(),
            message_id: call_msg_id,
            session_id: agent.session_id,
        },
        tool_name: "read".into(),
        call_id: "c1".into(),
        raw_input: String::new(),
        state: ToolState::Completed(ToolStateCompleted {
            input: serde_json::json!({}),
            output: "ok".into(),
            metadata: None,
            diff: None,
            images: vec![mew_message::ToolImage {
                mime: "image/png".into(),
                data: "A".repeat(3_000),
            }],
            time: ToolTime {
                start: 0,
                end: Some(1),
            },
        }),
    };
    agent
        .load_messages(vec![
            context_message(Role::User, "old".into()),
            Message {
                id: call_msg_id,
                session_id: agent.session_id,
                role: Role::Assistant,
                parts: vec![Part::ToolCall(old_call)],
                time: mew_message::Time {
                    created: 0,
                    completed: None,
                },
                assistant: None,
            },
            Message {
                id: result_msg_id,
                session_id: agent.session_id,
                role: Role::User,
                parts: vec![Part::ToolResult(ToolResultPart {
                    base: PartBase {
                        id: ulid::Ulid::new(),
                        message_id: result_msg_id,
                        session_id: agent.session_id,
                    },
                    call_id: "c1".into(),
                })],
                time: mew_message::Time {
                    created: 0,
                    completed: None,
                },
                assistant: None,
            },
        ])
        .await;

    let mut events = agent.run_with_parts(
        "latest request".into(),
        vec![Part::File(mew_message::FilePart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: mew_message::MessageId::new(),
                session_id: agent.session_id,
            },
            mime: "image/png".into(),
            filename: Some("img.png".into()),
            url: format!("data:image/png;base64,{}", "B".repeat(10_000)),
        })],
        None,
    );
    while events.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert!(captured[0].messages.iter().any(|message| message
        .parts
        .iter()
        .any(|part| matches!(part, Part::Compaction(_)))));
}

#[tokio::test]
async fn child_guidance_that_exceeds_replay_budget_is_not_admitted() {
    let provider = Arc::new(ReplayBudgetProvider {
        captured: StdMutex::new(vec![]),
        max_bytes: 2_000,
    });
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let guidance = Arc::new(crate::child_guidance::ChildGuidance::default());
    agent.child_guidance = Some(guidance.clone());
    let mut receipt = Box::pin(guidance.guide("replay-test", "x".repeat(6_000)));
    assert!(futures::poll!(&mut receipt).is_pending());
    let mut events = agent.run("small request".into());
    while events.recv().await.is_some() {}
    assert!(
        matches!(receipt.await, Err(mew_subagents::ChildGuidanceError::Rejected(message)) if message.contains("replay limit"))
    );
    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert!(serde_json::to_vec(&captured[0].messages).unwrap().len() <= provider.max_bytes);
}

#[tokio::test]
async fn pre_cancelled_turn_persists_input_without_requesting_provider() {
    let directory = tempfile::tempdir().unwrap();
    let session_id = mew_message::SessionId::new();
    let writer = mew_session::Writer::open_at(directory.path(), &session_id.to_string())
        .await
        .unwrap();
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "next turn succeeds",
    )]));
    let agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        Some(session_id),
    );
    let token = tokio_util::sync::CancellationToken::new();
    token.cancel();
    let mut events = agent.run_with_parts("accepted input".into(), vec![], Some(token));
    let mut aborted = false;
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Some(event) = events.recv().await {
            if matches!(event, AgentEvent::Error(message) if message == "aborted") {
                aborted = true;
            }
        }
    })
    .await
    .expect("cancelled turn must finish");

    assert!(aborted, "cancelled turn must report its terminal outcome");
    assert!(provider.captured.lock().unwrap().is_empty());
    let history = mew_session::Reader::load_from(directory.path(), &session_id.to_string())
        .await
        .unwrap();
    assert_eq!(history, *agent.messages.lock().await);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].role, Role::User);
    assert!(matches!(&history[0].parts[0], Part::Text(part) if part.text == "accepted input"));

    let mut events = agent.run("follow up".into());
    while events.recv().await.is_some() {}
    assert_eq!(provider.captured.lock().unwrap().len(), 1);
    assert!(agent.messages.lock().await.iter().any(|message| {
        message.role == Role::Assistant
            && message
                .parts
                .iter()
                .any(|part| matches!(part, Part::Text(part) if part.text == "next turn succeeds"))
    }));
}

#[tokio::test]
async fn model_changes_refresh_the_request_prompt_without_mutating_saved_agent_state() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response("first"),
        FakeProvider::text_response("second"),
        FakeProvider::text_response("restored"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.set_model_info("first", "fixture");
    agent.set_prompt_cache_retention(crate::PromptCacheRetention::from_secs(Some(3600)));
    agent.set_system("first model scaffold".into());
    let mut events = agent.run("hello".into());
    while events.recv().await.is_some() {}
    let saved = agent.clone();

    agent.set_model_info("second", "fixture");
    agent.set_system("second model scaffold".into());
    let mut events = agent.run("continue".into());
    while events.recv().await.is_some() {}
    let mut events = saved.run("restore".into());
    while events.recv().await.is_some() {}

    let requests = provider.captured.lock().unwrap();
    assert!(requests[1].system.contains("second model scaffold"));
    assert!(requests[2].system.contains("first model scaffold"));
}

struct EchoTool {
    schema: serde_json::Value,
    sensitivity: Sensitivity,
}

impl EchoTool {
    fn mutating() -> Self {
        Self {
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "input": { "type": "string" }
                }
            }),
            sensitivity: Sensitivity::Mutating,
        }
    }
}

#[async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }
    fn description(&self) -> &str {
        "echoes input"
    }
    fn schema(&self) -> &serde_json::Value {
        &self.schema
    }
    fn sensitivity(&self) -> Sensitivity {
        self.sensitivity
    }
    async fn execute(
        &self,
        _ctx: ToolCtx,
        input: serde_json::Value,
    ) -> Result<ToolOutput, mew_tools::ToolError> {
        Ok(ToolOutput {
            output: input.to_string(),
            error: String::new(),
            diff: None,
            images: vec![],
            metadata: None,
            file_delta: None,
        })
    }
}

/// A tool that signals when it starts executing and then blocks until a
/// release signal arrives. Lets a test inject state (e.g. guidance) while a
/// tool call is in flight, before the next provider request is built.
struct BlockingTool {
    started: tokio::sync::mpsc::Sender<()>,
    release: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<()>>,
    schema: serde_json::Value,
}

impl BlockingTool {
    fn new() -> (
        Arc<Self>,
        tokio::sync::mpsc::Receiver<()>,
        tokio::sync::mpsc::Sender<()>,
    ) {
        let (started_tx, started_rx) = tokio::sync::mpsc::channel(1);
        let (release_tx, release_rx) = tokio::sync::mpsc::channel(1);
        (
            Arc::new(Self {
                started: started_tx,
                release: tokio::sync::Mutex::new(release_rx),
                schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "input": { "type": "string" }
                    }
                }),
            }),
            started_rx,
            release_tx,
        )
    }
}

#[async_trait]
impl Tool for BlockingTool {
    fn name(&self) -> &str {
        "blocking"
    }
    fn description(&self) -> &str {
        "blocks until released"
    }
    fn schema(&self) -> &serde_json::Value {
        &self.schema
    }
    fn sensitivity(&self) -> Sensitivity {
        Sensitivity::Mutating
    }
    async fn execute(
        &self,
        _ctx: ToolCtx,
        input: serde_json::Value,
    ) -> Result<ToolOutput, mew_tools::ToolError> {
        let _ = self.started.send(()).await;
        let mut release = self.release.lock().await;
        let _ = release.recv().await;
        Ok(ToolOutput {
            output: input.to_string(),
            error: String::new(),
            diff: None,
            images: vec![],
            metadata: None,
            file_delta: None,
        })
    }
}

#[cfg(unix)]
struct AgyFixtureBoundary(std::path::PathBuf);
#[cfg(unix)]
impl mew_agy::process::IsolationBoundary for AgyFixtureBoundary {
    fn wrap(
        &self,
        mut spec: mew_agy::process::LaunchSpec,
        _: &std::path::Path,
    ) -> std::io::Result<mew_agy::process::LaunchSpec> {
        spec.program = "/usr/bin/python3".into();
        spec.args = vec!["-u".into(), self.0.as_os_str().into()];
        Ok(spec)
    }
}

#[cfg(unix)]
struct AgyFixtureProvider(mew_agy::provider::AgyProvider<AgyFixtureBoundary>);
#[cfg(unix)]
#[async_trait]
impl Provider for AgyFixtureProvider {
    fn name(&self) -> &str {
        "agy-fixture"
    }
    async fn stream(&self, mut req: Request) -> Result<EventStream, ProviderError> {
        req.model = "fixture".into();
        self.0.stream(req).await
    }
    async fn replay_budget(&self, req: &Request) -> Result<Option<(usize, usize)>, ProviderError> {
        self.0.replay_budget(req).await
    }
    async fn can_accept_guidance(&self, req: &Request) -> Result<bool, ProviderError> {
        self.0.can_accept_guidance(req).await
    }
    async fn abandon_pending(&self, session_id: mew_message::SessionId) {
        self.0.abandon_pending(session_id).await
    }
    async fn allows_readonly_spill_path(
        &self,
        session_id: mew_message::SessionId,
        path: &std::path::Path,
    ) -> bool {
        self.0.allows_readonly_spill_path(session_id, path).await
    }
}

#[cfg(unix)]
fn agy_fixture_provider(directory: &std::path::Path) -> Arc<AgyFixtureProvider> {
    let script = directory.join("agy-fixture.py");
    std::fs::write(&script, r#"import sys,json,urllib.request
while True:
 line=sys.stdin.readline()
 if not line: break
 msg=json.loads(line)
 method=msg.get('method')
 req_id=msg.get('id')
 if method=='initialize':
  print(json.dumps({'jsonrpc':'2.0','id':req_id,'result':{'protocolVersion':1}}),flush=True)
 elif method=='authenticate':
  print(json.dumps({'jsonrpc':'2.0','id':req_id,'result':{}}),flush=True)
 elif method=='session/new':
  print(json.dumps({'jsonrpc':'2.0','id':req_id,'result':{'sessionId':'s-fixture'}}),flush=True)
 elif method in ('session/set_model','session/close'):
  if req_id is not None:
   print(json.dumps({'jsonrpc':'2.0','id':req_id,'result':{}}),flush=True)
  if method=='session/close':
   break
 elif method=='session/prompt':
  prompt=json.dumps(msg['params']['prompt'])
  if 'steer now' in prompt:
   print(json.dumps({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':'s-fixture','update':{'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':'guidance received'}}}}),flush=True)
   print(json.dumps({'jsonrpc':'2.0','id':req_id,'result':{'stopReason':'end_turn'}}),flush=True)
  else:
   with open('.agents/mcp_config.json') as f: url=json.load(f)['mcpServers']['mew']['serverUrl']
   def post(body,sid=None):
    h={'Content-Type':'application/json'}
    if sid: h['mcp-session-id']=sid
    with urllib.request.urlopen(urllib.request.Request(url,data=json.dumps(body).encode(),headers=h)) as r: return r.headers,r.read()
   h,_=post({'jsonrpc':'2.0','id':1,'method':'initialize','params':{'protocolVersion':'2025-11-25','capabilities':{},'clientInfo':{'name':'fixture','version':'1'}}})
   sid=h['mcp-session-id']
   post({'jsonrpc':'2.0','method':'notifications/initialized'},sid)
   post({'jsonrpc':'2.0','id':2,'method':'tools/call','params':{'name':'blocking','arguments':{'input':'first'}}},sid)
   print(json.dumps({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':'s-fixture','update':{'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':'first response'}}}}),flush=True)
   print(json.dumps({'jsonrpc':'2.0','id':req_id,'result':{'stopReason':'end_turn'}}),flush=True)
"#).unwrap();
    Arc::new(AgyFixtureProvider(mew_agy::provider::AgyProvider::new(
        mew_agy::provider::Config {
            executable: "/usr/bin/python3".into(),
            workspace_parent: directory.into(),
            environment: vec![],
            lifetime: std::time::Duration::from_secs(20),
        },
        AgyFixtureBoundary(script),
    )))
}

#[cfg(unix)]
#[tokio::test]
async fn agy_rejects_child_guidance_during_tool_before_persisting_and_completes_tool() {
    let directory = tempfile::tempdir().unwrap();
    let provider = agy_fixture_provider(directory.path());
    let (tool, mut started, release) = BlockingTool::new();
    let mut agent = Agent::new(provider, Arc::new(NopDispatcher), None, vec![tool], None);
    agent.set_permission_engine(Arc::new(mew_config::permissions::PermissionEngine::new(
        vec![],
    )));
    let guidance = Arc::new(crate::child_guidance::ChildGuidance::default());
    agent.child_guidance = Some(guidance.clone());
    let mut events = agent.run("call the tool".into());
    loop {
        tokio::select! {
            result = started.recv() => { assert!(result.is_some()); break; }
            event = events.recv() => match event {
                Some(AgentEvent::PermissionRequest { tx, .. }) => { let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce); }
                Some(AgentEvent::Error(message)) => panic!("unexpected error: {message}"),
                Some(_) => {},
                None => panic!("turn ended before tool"),
            }
        }
    }
    let mut receipt = Box::pin(guidance.guide("id", "steer now".into()));
    assert!(futures::poll!(&mut receipt).is_pending());
    release.send(()).await.unwrap();
    let mut text = String::new();
    while let Some(event) = events.recv().await {
        match event {
            AgentEvent::Provider(ProviderEvent::PartDelta {
                field: "text",
                delta,
                ..
            }) => text.push_str(&delta),
            AgentEvent::Error(message) => panic!("unexpected error: {message}"),
            _ => {}
        }
    }
    assert!(
        matches!(receipt.await, Err(mew_subagents::ChildGuidanceError::Rejected(message)) if message.contains("tool") && message.contains("retry"))
    );
    assert_eq!(text, "first response");
    assert!(started.try_recv().is_err(), "tool executed more than once");
    assert!(!agent
        .messages
        .lock()
        .await
        .iter()
        .flat_map(|message| &message.parts)
        .any(|part| matches!(part, Part::Text(text) if text.text == "steer now")));
}

#[cfg(unix)]
#[tokio::test]
async fn agy_defers_queued_guidance_until_after_tool_without_replaying_the_tool() {
    let directory = tempfile::tempdir().unwrap();
    let provider = agy_fixture_provider(directory.path());
    let (tool, mut started, release) = BlockingTool::new();
    let mut agent = Agent::new(provider, Arc::new(NopDispatcher), None, vec![tool], None);
    agent.set_permission_engine(Arc::new(mew_config::permissions::PermissionEngine::new(
        vec![],
    )));
    let mut events = agent.run("call the tool".into());
    loop {
        tokio::select! {
            result = started.recv() => { assert!(result.is_some()); break; }
            event = events.recv() => match event {
                Some(AgentEvent::PermissionRequest { tx, .. }) => { let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce); }
                Some(AgentEvent::Error(message)) => panic!("unexpected error: {message}"),
                Some(_) => {},
                None => panic!("turn ended before tool"),
            }
        }
    }
    agent.enqueue_guidance("steer now".into()).await;
    release.send(()).await.unwrap();
    let mut text = String::new();
    while let Some(event) = events.recv().await {
        match event {
            AgentEvent::Provider(ProviderEvent::PartDelta {
                field: "text",
                delta,
                ..
            }) => text.push_str(&delta),
            AgentEvent::Error(message) => panic!("unexpected error: {message}"),
            _ => {}
        }
    }
    assert_eq!(text, "first responseguidance received");
    assert!(started.try_recv().is_err(), "tool executed more than once");
    assert!(agent.pending_guidance.lock().await.is_empty());
    let messages = agent.messages.lock().await;
    let visible: Vec<_> = messages
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    let first = visible
        .iter()
        .position(|text| *text == "first response")
        .unwrap();
    let guide = visible
        .iter()
        .position(|text| *text == "steer now")
        .unwrap();
    let final_text = visible
        .iter()
        .position(|text| *text == "guidance received")
        .unwrap();
    assert!(
        first < guide && guide < final_text,
        "guidance should follow the completed handoff"
    );
}

// ------------------------------------------------------------------
// Unit tests
// ------------------------------------------------------------------

#[tokio::test]
async fn test_set_system() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    // Agent is not mutable because set_system takes &mut self.
    // We need to create it as mutable.
    let mut agent = agent;
    agent.set_system("you are a cat".into());
    assert_eq!(agent.system, "you are a cat");
}

#[tokio::test]
async fn test_active_thinking_variant_defaults_off_and_roundtrips() {
    let mut agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    // Defaults to "unset" (no thinking pill) until a variant is applied.
    assert_eq!(agent.active_thinking_variant(), None);

    agent.set_active_thinking_variant(Some("budget:8192".into()));
    assert_eq!(agent.active_thinking_variant(), Some("budget:8192"));

    agent.set_active_thinking_variant(None);
    assert_eq!(agent.active_thinking_variant(), None);
}

#[tokio::test]
async fn test_clear_context_empties_messages() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let msg = Message {
        id: ulid::Ulid::new(),
        session_id: agent.session_id,
        role: Role::User,
        parts: vec![Part::Text(TextPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: ulid::Ulid::new(),
                session_id: agent.session_id,
            },
            text: "hello".into(),
            synthetic: false,
        })],
        time: Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    };
    agent.load_messages(vec![msg]).await;
    assert_eq!(agent.messages.lock().await.len(), 1);

    agent.clear_context().await.unwrap();
    assert_eq!(agent.messages.lock().await.len(), 0);
}

#[tokio::test]
async fn test_clear_context_preserves_permission_caches() {
    // /clear resets the visible context (messages) and writes a synthetic
    // marker to the session log. It does NOT wipe the in-memory permission
    // caches — `session_allows` and `workspace_allowances` are tied to the
    // session lifetime (the JSONL log), not the visible context. This test
    // pins that decision so future refactors don't quietly change it.
    let mut agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );

    let engine = std::sync::Arc::new(mew_config::permissions::PermissionEngine::new(vec![]));
    agent.set_permission_engine(engine.clone());

    // 1. `session_allows` survives `/clear`.
    engine.add_session_allow("write").await;
    let write_input = serde_json::json!({"path": "foo.rs"});
    let before = engine
        .check(
            "write",
            &write_input,
            Sensitivity::Mutating,
            std::path::Path::new("."),
        )
        .await;
    assert_eq!(
        before,
        mew_hooks::PermissionDecision::AllowOnce,
        "session-allow should hit before /clear"
    );

    agent.clear_context().await.unwrap();
    assert_eq!(
        agent.messages.lock().await.len(),
        0,
        "messages should be empty after /clear"
    );

    let after = engine
        .check(
            "write",
            &write_input,
            Sensitivity::Mutating,
            std::path::Path::new("."),
        )
        .await;
    assert_eq!(
        after,
        mew_hooks::PermissionDecision::AllowOnce,
        "session-allow MUST survive /clear — tied to session lifetime, not context"
    );

    // 2. `workspace_allowances` survives `/clear` (same lifetime argument).
    let dir = std::path::PathBuf::from("/tmp/outside-workspace");
    agent.workspace_allowances.lock().await.insert(dir.clone());
    assert!(agent.workspace_allowances.lock().await.contains(&dir));

    agent.clear_context().await.unwrap();

    assert!(
        agent.workspace_allowances.lock().await.contains(&dir),
        "workspace_allowances MUST survive /clear — tied to session lifetime, not context"
    );
}

#[tokio::test]
async fn test_clear_context_writes_marker_to_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let session_id = format!("clear-test-{}", ulid::Ulid::new());
    let writer = mew_session::Writer::open_at(tmp.path(), &session_id)
        .await
        .expect("open session");
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );

    agent.clear_context().await.unwrap();

    let msgs = mew_session::Reader::load_from(tmp.path(), &session_id)
        .await
        .expect("load session");
    assert_eq!(msgs.len(), 1, "exactly the clear marker should be on disk");
    assert_eq!(msgs[0].role, Role::User);
    let is_synthetic_marker = msgs[0].parts.iter().any(|p| match p {
        Part::Text(tp) => tp.synthetic,
        _ => false,
    });
    assert!(
        is_synthetic_marker,
        "marker should carry a synthetic text part"
    );
}

#[tokio::test]
async fn clear_context_stays_cleared_after_session_reload() {
    let directory = tempfile::tempdir().unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    let old = context_message(Role::User, "Discard this old instruction.".into());
    let retained = context_message(Role::User, "Use the new instructions.".into());
    agent.append_message(old.clone()).await;
    agent.clear_context().await.unwrap();
    agent.append_message(retained.clone()).await;

    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    assert_eq!(
        history.first(),
        Some(&old),
        "the transcript remains complete"
    );
    let resumed = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    resumed.load_messages(history).await;
    assert_eq!(*resumed.messages.lock().await, vec![retained]);
}

#[tokio::test]
async fn failed_clear_preserves_live_and_reloaded_context() {
    let directory = tempfile::tempdir().unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let transcript = writer.path().clone();
    let saved = transcript.with_extension("saved");
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    let original = context_message(Role::User, "Keep this instruction.".into());
    agent.append_message(original.clone()).await;
    tokio::fs::rename(&transcript, &saved).await.unwrap();
    tokio::fs::create_dir(&transcript).await.unwrap();

    assert!(agent.clear_context().await.is_err());
    assert_eq!(*agent.messages.lock().await, vec![original.clone()]);

    tokio::fs::remove_dir(&transcript).await.unwrap();
    tokio::fs::rename(&saved, &transcript).await.unwrap();
    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    assert_eq!(history, vec![original]);
}

#[tokio::test]
async fn clear_succeeds_when_the_transcript_commits_but_metadata_cannot_update() {
    let directory = tempfile::tempdir().unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let metadata = writer.path().with_file_name("meta.json");
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    let original = context_message(Role::User, "Clear this instruction.".into());
    agent.append_message(original.clone()).await;
    tokio::fs::remove_file(&metadata).await.unwrap();

    agent.clear_context().await.unwrap();
    assert!(agent.messages.lock().await.is_empty());
    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    assert_eq!(history.first(), Some(&original));
    assert!(matches!(
        history.last().map(|message| message.parts.as_slice()),
        Some([Part::Text(marker)]) if marker.synthetic && marker.text == crate::turn::CONTEXT_CLEARED_TEXT
    ));
}

#[tokio::test]
async fn manual_compaction_commits_when_metadata_update_fails() {
    let directory = tempfile::tempdir().unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let metadata = writer.path().with_file_name("meta.json");
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    agent.keep_turns = 1;
    agent
        .append_message(context_message(Role::User, "old".into()))
        .await;
    agent
        .append_message(context_message(Role::Assistant, "new".into()))
        .await;
    tokio::fs::remove_file(metadata).await.unwrap();
    assert_eq!(agent.compact_context().await.unwrap(), 1);
    let live = agent.messages.lock().await.clone();
    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    let resumed = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    resumed.load_messages(history).await;
    assert_eq!(*resumed.messages.lock().await, live);
}

#[tokio::test]
async fn failed_manual_compaction_keeps_live_and_reloaded_context() {
    let directory = tempfile::tempdir().unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let transcript = writer.path().clone();
    let saved = transcript.with_extension("saved");
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    agent.keep_turns = 1;
    agent
        .append_message(context_message(Role::User, "old".into()))
        .await;
    agent
        .append_message(context_message(Role::Assistant, "new".into()))
        .await;
    let live = agent.messages.lock().await.clone();
    tokio::fs::rename(&transcript, &saved).await.unwrap();
    tokio::fs::create_dir(&transcript).await.unwrap();
    assert!(agent.compact_context().await.is_err());
    assert_eq!(*agent.messages.lock().await, live);
    tokio::fs::remove_dir(&transcript).await.unwrap();
    tokio::fs::rename(&saved, &transcript).await.unwrap();
    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    let resumed = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    resumed.load_messages(history).await;
    assert_eq!(*resumed.messages.lock().await, live);
}

#[tokio::test]
async fn compaction_rejects_oversized_flagged_content_without_committing() {
    let directory = tempfile::tempdir().unwrap();
    let id = ulid::Ulid::new().to_string();
    let path = directory.path().join("large.txt");
    std::fs::write(&path, "x".repeat(1024 * 1024 + 1)).unwrap();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    agent.keep_turns = 1;
    agent
        .append_message(context_message(Role::User, "old".into()))
        .await;
    agent
        .append_message(context_message(Role::Assistant, "new".into()))
        .await;
    agent.flagged_files.lock().await.push(FlaggedFile {
        path,
        mode: FlagMode::Included,
    });
    let before = agent.messages.lock().await.clone();
    let error = agent.compact_context().await.unwrap_err();
    assert!(
        error.contains("flagged") && error.contains("too large"),
        "{error}"
    );
    assert_eq!(*agent.messages.lock().await, before);
    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    assert_eq!(history, before);
}

#[tokio::test]
async fn compaction_rejects_a_concurrent_flag_change() {
    use mew_hooks::ChatParams;
    struct CompactionGate {
        inner: NopDispatcher,
        entered: tokio::sync::Notify,
        proceed: tokio::sync::Notify,
    }
    #[async_trait::async_trait]
    impl mew_hooks::Dispatcher for CompactionGate {
        async fn on_chat_params(&self, params: ChatParams) -> ChatParams {
            self.inner.on_chat_params(params).await
        }
        async fn on_chat_headers(&self, headers: http::HeaderMap) -> http::HeaderMap {
            headers
        }
        async fn init(&self, _: &mew_hooks::PluginHost) {}
        async fn shutdown(&self) {}
        async fn on_register_tools(&self) -> Vec<mew_hooks::ToolRegistration> {
            self.inner.on_register_tools().await
        }
        async fn on_register_slash_commands(&self) -> Vec<mew_hooks::SlashCommandDef> {
            self.inner.on_register_slash_commands().await
        }
        async fn execute_slash_command(&self, c: &str, a: &str) -> Option<String> {
            self.inner.execute_slash_command(c, a).await
        }
        async fn on_provider_event(&self, ev: &mew_provider::ProviderEvent) {
            self.inner.on_provider_event(ev).await
        }
        async fn on_tool_error(&self, c: &mew_hooks::ToolCall, e: &str) {
            self.inner.on_tool_error(c, e).await
        }
        async fn on_subagent_start(&self, n: &str, p: &str, d: Option<&str>) {
            self.inner.on_subagent_start(n, p, d).await
        }
        async fn on_subagent_end(&self, n: &str, p: &str, o: &str) {
            self.inner.on_subagent_end(n, p, o).await
        }
        async fn on_turn_end(&self, m: &[mew_message::Message]) {
            self.inner.on_turn_end(m).await
        }
        async fn on_pre_model_turn(&self, m: &[mew_message::Message], s: &str) {
            self.inner.on_pre_model_turn(m, s).await
        }
        async fn on_stop(&self) {
            self.inner.on_stop().await
        }
        async fn on_pre_compaction(&self, _: &[mew_message::Message]) {
            self.entered.notify_one();
            self.proceed.notified().await;
        }
        async fn on_post_compaction(&self, m: &[mew_message::Message]) {
            self.inner.on_post_compaction(m).await
        }
        async fn on_chat_message(&self, msg: mew_message::Message) -> mew_message::Message {
            self.inner.on_chat_message(msg).await
        }
        async fn on_system_prompt(&self, p: String) -> String {
            self.inner.on_system_prompt(p).await
        }
        async fn on_tool_execute_before(
            &self,
            c: &mew_hooks::ToolCall,
            v: serde_json::Value,
        ) -> mew_hooks::HookOutcome<serde_json::Value> {
            self.inner.on_tool_execute_before(c, v).await
        }
        async fn on_tool_execute_after(
            &self,
            c: &mew_hooks::ToolCall,
            o: mew_hooks::ToolOutput,
        ) -> mew_hooks::ToolOutput {
            self.inner.on_tool_execute_after(c, o).await
        }
        async fn on_permission_ask(
            &self,
            c: &mew_hooks::ToolCall,
            d: mew_hooks::PermissionDecision,
        ) -> mew_hooks::HookOutcome<mew_hooks::PermissionDecision> {
            self.inner.on_permission_ask(c, d).await
        }
        async fn on_shell_env(
            &self,
            e: std::collections::HashMap<String, String>,
        ) -> std::collections::HashMap<String, String> {
            self.inner.on_shell_env(e).await
        }
        async fn on_user_input(&self, p: String) -> String {
            self.inner.on_user_input(p).await
        }
        async fn on_persona_change(&self, o: Option<&str>, n: &str) {
            self.inner.on_persona_change(o, n).await
        }
        async fn on_session_save(&self) {
            self.inner.on_session_save().await
        }
        async fn on_model_finish(&self, f: &str, i: u32, o: u32, c: f64) {
            self.inner.on_model_finish(f, i, o, c).await
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("plan.md");
    std::fs::write(&file, "important").unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let gate = Arc::new(CompactionGate {
        inner: NopDispatcher,
        entered: tokio::sync::Notify::new(),
        proceed: tokio::sync::Notify::new(),
    });
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        gate.clone(),
        Some(writer),
        vec![],
        None,
    );
    agent.keep_turns = 1;
    agent
        .append_message(context_message(Role::User, "old".into()))
        .await;
    agent
        .append_message(context_message(Role::Assistant, "new".into()))
        .await;
    agent.flagged_files.lock().await.push(FlaggedFile {
        path: file.clone(),
        mode: FlagMode::Included,
    });
    let before = agent.messages.lock().await.clone();
    let mut compacting = agent.clone();
    let task = tokio::spawn(async move { compacting.compact_context().await });
    tokio::time::timeout(std::time::Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
    let change = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        agent.unflag_file(&file.display().to_string()),
    )
    .await;
    gate.proceed.notify_one();
    assert!(change.unwrap().unwrap().is_empty());
    let error = task.await.unwrap().unwrap_err();
    assert!(error.contains("Flagged files changed"), "{error}");
    assert_eq!(*agent.messages.lock().await, before);
    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    assert_eq!(history, before);
}

#[tokio::test]
#[cfg(unix)]
async fn compaction_rejects_fifo_without_blocking_unflag() {
    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("slow-plan");
    nix::unistd::mkfifo(
        &fifo,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    agent.keep_turns = 1;
    agent
        .append_message(context_message(Role::User, "old".into()))
        .await;
    agent
        .append_message(context_message(Role::Assistant, "new".into()))
        .await;
    agent.flagged_files.lock().await.push(FlaggedFile {
        path: fifo.clone(),
        mode: FlagMode::Included,
    });
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), agent.compact_context())
        .await
        .expect("FIFO blocked compaction");
    assert!(result.unwrap_err().contains("not a regular file"));
    assert!(agent
        .unflag_file(&fifo.display().to_string())
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn missing_flagged_file_does_not_discard_previous_context() {
    let directory = tempfile::tempdir().unwrap();
    let id = ulid::Ulid::new().to_string();
    let file = directory.path().join("plan.md");
    std::fs::write(&file, "important plan").unwrap();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    agent.keep_turns = 1;
    agent
        .append_message(context_message(Role::User, "old".into()))
        .await;
    agent
        .append_message(context_message(Role::Assistant, "new".into()))
        .await;
    agent.flagged_files.lock().await.push(FlaggedFile {
        path: file.clone(),
        mode: FlagMode::Included,
    });
    assert!(agent.compact_context().await.unwrap() > 0);
    let before = agent.messages.lock().await.clone();
    std::fs::remove_file(file).unwrap();
    let error = agent.compact_context().await.unwrap_err();
    assert!(error.contains("Could not read flagged file"));
    assert!(error.contains("/unflag"), "{error}");
    assert!(error.contains("Pinned context"), "{error}");
    assert_eq!(*agent.messages.lock().await, before);
    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    let resumed = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    resumed.load_messages(history).await;
    assert_eq!(*resumed.messages.lock().await, before);
}

#[tokio::test]
async fn failed_unflag_preserves_the_saved_flag() {
    let directory = tempfile::tempdir().unwrap();
    let id = ulid::Ulid::new().to_string();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    let file = directory.path().join("plan.md");
    agent.flagged_files.lock().await.push(FlaggedFile {
        path: file.clone(),
        mode: FlagMode::Included,
    });
    let state = directory.path().join(&id).join("flagged-files.json");
    mew_tools::tools::flag_important::save_flagged_files(&state, &agent.flagged_files.lock().await)
        .await
        .unwrap();
    let backup = state.with_extension("backup");
    tokio::fs::rename(&state, &backup).await.unwrap();
    tokio::fs::create_dir(&state).await.unwrap();
    assert!(agent
        .unflag_file(&file.display().to_string())
        .await
        .is_err());
    assert_eq!(agent.flagged_files.lock().await.len(), 1);
    tokio::fs::remove_dir(&state).await.unwrap();
    tokio::fs::rename(&backup, &state).await.unwrap();
    let restored = mew_tools::tools::flag_important::load_flagged_files(&state)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].path, file);
}

#[tokio::test]
async fn manual_compaction_preserves_flagged_files_after_reload() {
    let directory = tempfile::tempdir().unwrap();
    let id = ulid::Ulid::new().to_string();
    let plan = directory.path().join("plan.md");
    let reference = directory.path().join("reference.md");
    std::fs::write(&plan, "preserved plan").unwrap();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let mut agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    agent.keep_turns = 1;
    agent
        .append_message(context_message(Role::User, "old".into()))
        .await;
    agent
        .append_message(context_message(Role::Assistant, "new".into()))
        .await;
    agent.flagged_files.lock().await.extend([
        FlaggedFile {
            path: plan.clone(),
            mode: FlagMode::Included,
        },
        FlaggedFile {
            path: reference.clone(),
            mode: FlagMode::Referenced,
        },
    ]);
    assert_eq!(agent.compact_context().await.unwrap(), 1);
    let live = agent.messages.lock().await.clone();
    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let mut resumed = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    resumed.keep_turns = 1;
    resumed.restore_flagged_files().await.unwrap();
    resumed.load_messages(history).await;
    assert_eq!(*resumed.messages.lock().await, live);
    assert_eq!(resumed.flagged_files.lock().await.len(), 2);
    assert!(resumed.compact_context().await.unwrap() > 0);
    let live = resumed.messages.lock().await.clone();
    let history = mew_session::Reader::load_from(directory.path(), &id)
        .await
        .unwrap();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let mut again = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    again.keep_turns = 1;
    again.restore_flagged_files().await.unwrap();
    again.load_messages(history).await;
    assert_eq!(*again.messages.lock().await, live);
    again
        .unflag_file(&plan.display().to_string())
        .await
        .unwrap();
    let writer = mew_session::Writer::open_at(directory.path(), &id)
        .await
        .unwrap();
    let final_agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    final_agent.restore_flagged_files().await.unwrap();
    let flags = final_agent.flagged_files.lock().await;
    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0].path, reference);
    drop(flags);
    final_agent
        .flag_file_if_absent(FlaggedFile {
            path: plan,
            mode: FlagMode::Included,
        })
        .await
        .unwrap();
    assert_eq!(
        final_agent.flagged_files.lock().await.len(),
        1,
        "an explicitly unflagged plan should not be re-added automatically"
    );
}

#[tokio::test]
async fn test_flagged_files_re_injected_after_compaction() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let plan_path = tmp.path().join("plan.md");
    std::fs::write(&plan_path, "# THE PLAN\nstep 1: do the thing").unwrap();

    let script = FakeProvider::text_response("ok");
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![script]));

    let mut agent = Agent::new(
        provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    // Forced compaction leaves room for the current prompt and included plan.
    agent.context_window = 256;
    agent.keep_turns = 1;
    agent.compaction_summarize_with_llm = false;

    // Pre-populate history so compaction has something to compact away.
    let old_msg = Message {
        id: ulid::Ulid::new(),
        session_id: agent.session_id,
        role: Role::User,
        parts: vec![Part::Text(TextPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: ulid::Ulid::new(),
                session_id: agent.session_id,
            },
            text: "old conversation that should be compacted away".into(),
            synthetic: false,
        })],
        time: Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    };
    agent.load_messages(vec![old_msg]).await;

    // Flag the plan file as important in Included mode.
    agent.flagged_files.lock().await.push(FlaggedFile {
        path: plan_path.clone(),
        mode: FlagMode::Included,
    });

    agent.force_compact().await;

    let mut rx = agent.run("next prompt".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    assert!(
        !captured.is_empty(),
        "provider should have received at least one request"
    );
    let request_msgs = &captured[0].messages;
    let has_flagged_content = request_msgs.iter().any(|m| {
        m.parts.iter().any(|p| match p {
            Part::Text(tp) => tp.text.contains("THE PLAN"),
            _ => false,
        })
    });
    assert!(
        has_flagged_content,
        "flagged file content should be re-injected into the request after compaction"
    );
}

#[tokio::test]
async fn test_compaction_keeps_tool_call_with_result() {
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "ok",
    )]));
    let mut agent = Agent::new(
        provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 100;
    agent.keep_turns = 2;
    agent.compaction_summarize_with_llm = false;

    let old_id = ulid::Ulid::new();
    let old = Message {
        id: old_id,
        session_id: agent.session_id,
        role: Role::User,
        parts: vec![Part::Text(TextPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: old_id,
                session_id: agent.session_id,
            },
            text: "old context".into(),
            synthetic: false,
        })],
        time: Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    };
    let call_id = "call-1".to_string();
    let call_message_id = ulid::Ulid::new();
    let call = Message {
        id: call_message_id,
        session_id: agent.session_id,
        role: Role::Assistant,
        parts: vec![Part::ToolCall(ToolCallPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: call_message_id,
                session_id: agent.session_id,
            },
            tool_name: "echo".into(),
            call_id: call_id.clone(),
            state: ToolState::Completed(ToolStateCompleted {
                input: serde_json::json!({"input": "hello"}),
                output: "hello".into(),
                metadata: None,
                diff: None,
                images: vec![],
                time: ToolTime {
                    start: 0,
                    end: Some(0),
                },
            }),
            raw_input: "{\"input\":\"hello\"}".into(),
        })],
        time: Time {
            created: 0,
            completed: Some(0),
        },
        assistant: None,
    };
    let result = Message {
        id: ulid::Ulid::new(),
        session_id: agent.session_id,
        role: Role::User,
        parts: vec![Part::ToolResult(ToolResultPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: ulid::Ulid::new(),
                session_id: agent.session_id,
            },
            call_id,
        })],
        time: Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    };
    agent.load_messages(vec![old, call, result]).await;
    agent.force_compact().await;

    let mut rx = agent.run("next".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    let request_messages = &captured[0].messages;
    assert!(!request_messages.iter().any(|message| message.id == old_id));
    assert!(request_messages.iter().any(|message| {
        message
            .parts
            .iter()
            .any(|part| matches!(part, Part::ToolCall(_)))
    }));
    assert!(request_messages.iter().any(|message| {
        message
            .parts
            .iter()
            .any(|part| matches!(part, Part::ToolResult(_)))
    }));
}

fn context_message(role: Role, text: String) -> Message {
    let id = ulid::Ulid::new();
    let session_id = ulid::Ulid::new();
    Message {
        id,
        session_id,
        role,
        parts: vec![Part::Text(TextPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: id,
                session_id,
            },
            text,
            synthetic: false,
        })],
        time: Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    }
}

#[tokio::test]
async fn rejects_request_when_persona_tools_and_output_reserve_leave_no_room() {
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "ok",
    )]));
    let mut tool = EchoTool::mutating();
    tool.schema["description"] = serde_json::json!("additional schema detail ".repeat(30));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(tool)],
        None,
    );
    agent.set_model_info("gpt-4o", "fixture");
    agent.context_window = 128;
    agent.default_max_output_tokens = 32;
    agent.persona_prompt = Some("additional persona guidance ".repeat(20));

    let mut events = agent.run("hello".into());
    let mut overflow = false;
    while let Some(event) = events.recv().await {
        if matches!(event, AgentEvent::Error(message) if message.contains("context window")) {
            overflow = true;
        }
    }

    assert!(overflow);
    assert!(provider.captured.lock().unwrap().is_empty());
    assert_eq!(agent.messages.lock().await.len(), 1);
}

#[tokio::test]
async fn compaction_carries_recent_user_constraints_without_retaining_large_history() {
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "ok",
    )]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.set_model_info("gpt-4o", "fixture");
    agent.context_window = 1024;
    agent.default_max_output_tokens = 256;
    agent.keep_turns = 1;
    agent.compaction_summarize_with_llm = false;
    let historical = context_message(Role::User, "old bulk paste ".repeat(400));
    let constraint = context_message(Role::User, "Keep the public API stable.".into());
    let assistant = context_message(Role::Assistant, "Understood.".into());
    agent
        .load_messages(vec![historical, constraint, assistant])
        .await;

    let mut events = agent.run("Proceed with the migration.".into());
    while events.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    let text: Vec<_> = captured[0]
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            Part::Text(part) => Some(part.text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text
        .iter()
        .any(|text| text.contains("Keep the public API stable.")));
    assert!(text.iter().all(|text| !text.contains("old bulk paste")));
    assert_eq!(text.last(), Some(&"Proceed with the migration."));
}

#[tokio::test]
async fn test_compaction_marker_preserves_prefix_across_turns_and_resume() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let session_id = format!("compaction-test-{}", ulid::Ulid::new());
    let writer = mew_session::Writer::open_at(tmp.path(), &session_id)
        .await
        .expect("open session");
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response("first"),
        FakeProvider::text_response("second"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        Some(writer),
        vec![],
        None,
    );
    agent.context_window = 100;
    agent.keep_turns = 1;
    agent.compaction_summarize_with_llm = false;

    let old_id = ulid::Ulid::new();
    agent
        .append_message(Message {
            id: old_id,
            session_id: agent.session_id,
            role: Role::User,
            parts: vec![Part::Text(TextPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: old_id,
                    session_id: agent.session_id,
                },
                text: "old context".into(),
                synthetic: false,
            })],
            time: Time {
                created: 0,
                completed: None,
            },
            assistant: None,
        })
        .await;
    agent.force_compact().await;

    let mut first_rx = agent.run("first prompt".into());
    while first_rx.recv().await.is_some() {}
    let mut second_rx = agent.run("second prompt".into());
    while second_rx.recv().await.is_some() {}

    {
        let captured = provider.captured.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert_eq!(captured[0].messages[0], captured[1].messages[0]);
        assert!(captured[0].messages[0]
            .parts
            .iter()
            .any(|part| matches!(part, Part::Compaction(_))));
    }

    let raw = mew_session::Reader::load_from(tmp.path(), &session_id)
        .await
        .expect("load session");
    assert!(raw.iter().any(|message| {
        message
            .parts
            .iter()
            .any(|part| matches!(part, Part::Compaction(_)))
    }));

    let resumed_provider = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "resumed",
    )]));
    let resumed = Agent::new(
        resumed_provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    resumed.load_messages(raw).await;
    let resumed_messages = resumed.messages.lock().await.clone();
    assert!(!resumed_messages.iter().any(|message| message.id == old_id));
    assert!(resumed_messages.iter().any(|message| {
        message
            .parts
            .iter()
            .any(|part| matches!(part, Part::Compaction(_)))
    }));
    assert!(resumed_messages.iter().any(|message| {
        message
            .parts
            .iter()
            .any(|part| matches!(part, Part::Text(text) if text.text == "first prompt"))
    }));
    let mut events = resumed.run("resumed prompt".into());
    while events.recv().await.is_some() {}
    let captured = resumed_provider.captured.lock().unwrap();
    assert!(captured[0].messages.iter().any(|message| {
        message.role == Role::User
            && message
                .parts
                .iter()
                .any(|part| matches!(part, Part::Text(text) if text.text.contains("old context")))
    }));
}

#[test]
fn test_apply_delta_text() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut msg = Message {
        id: ulid::Ulid::new(),
        session_id: agent.session_id,
        role: Role::Assistant,
        parts: vec![Part::Text(TextPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: ulid::Ulid::new(),
                session_id: agent.session_id,
            },
            text: "hello".into(),
            synthetic: false,
        })],
        time: Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    };
    let part_id = msg.parts[0].id();
    agent.apply_delta(&mut msg, part_id, "text", " world");
    assert_eq!(
        match &msg.parts[0] {
            Part::Text(p) => &p.text,
            _ => panic!("expected text"),
        },
        "hello world"
    );
}

#[test]
fn test_apply_delta_reasoning() {
    use mew_message::ReasoningPart;

    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut msg = Message {
        id: ulid::Ulid::new(),
        session_id: agent.session_id,
        role: Role::Assistant,
        parts: vec![Part::Reasoning(ReasoningPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: ulid::Ulid::new(),
                session_id: agent.session_id,
            },
            text: "think".into(),
            signature: None,
            encrypted_content: None,
            provider_item_id: None,
        })],
        time: Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    };
    let part_id = msg.parts[0].id();
    agent.apply_delta(&mut msg, part_id, "text", "ing");
    assert_eq!(
        match &msg.parts[0] {
            Part::Reasoning(p) => &p.text,
            _ => panic!("expected reasoning"),
        },
        "thinking"
    );
}

#[test]
fn test_pending_tool_calls() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let session_id = agent.session_id;
    let msg_id = ulid::Ulid::new();
    let now = chrono::Utc::now().timestamp_millis();

    let pending_part = ToolCallPart {
        base: PartBase {
            id: ulid::Ulid::new(),
            message_id: msg_id,
            session_id,
        },
        tool_name: "echo".into(),
        call_id: "c1".into(),
        state: ToolState::Pending(ToolStatePending {
            input: serde_json::Value::Null,
            time: ToolTime {
                start: now,
                end: None,
            },
        }),
        raw_input: String::new(),
    };
    let completed_part = ToolCallPart {
        base: PartBase {
            id: ulid::Ulid::new(),
            message_id: msg_id,
            session_id,
        },
        tool_name: "echo".into(),
        call_id: "c2".into(),
        state: ToolState::Completed(mew_message::ToolStateCompleted {
            input: serde_json::Value::Null,
            output: "done".into(),
            metadata: None,
            diff: None,
            images: vec![],
            time: ToolTime {
                start: now,
                end: Some(now),
            },
        }),
        raw_input: String::new(),
    };

    let msg = Message {
        id: msg_id,
        session_id,
        role: Role::Assistant,
        parts: vec![
            Part::ToolCall(pending_part.clone()),
            Part::ToolCall(completed_part),
        ],
        time: Time {
            created: now,
            completed: None,
        },
        assistant: None,
    };

    let pending = agent.pending_tool_calls(&msg);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].call_id, "c1");
}

#[test]
fn test_update_tool_call() {
    use mew_message::ToolStateRunning;

    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let session_id = agent.session_id;
    let msg_id = ulid::Ulid::new();
    let part_id = ulid::Ulid::new();
    let now = chrono::Utc::now().timestamp_millis();

    let mut msg = Message {
        id: msg_id,
        session_id,
        role: Role::Assistant,
        parts: vec![Part::ToolCall(ToolCallPart {
            base: PartBase {
                id: part_id,
                message_id: msg_id,
                session_id,
            },
            tool_name: "echo".into(),
            call_id: "c1".into(),
            state: ToolState::Pending(ToolStatePending {
                input: serde_json::Value::Null,
                time: ToolTime {
                    start: now,
                    end: None,
                },
            }),
            raw_input: String::new(),
        })],
        time: Time {
            created: now,
            completed: None,
        },
        assistant: None,
    };

    let new_state = ToolState::Running(ToolStateRunning {
        input: serde_json::Value::Null,
        output: String::new(),
        time: ToolTime {
            start: now,
            end: None,
        },
    });
    agent.update_tool_call(&mut msg, part_id, new_state.clone());

    assert!(
        matches!(&msg.parts[0], Part::ToolCall(tc) if tc.base.id == part_id && matches!(tc.state, ToolState::Running(_)))
    );
}

// ------------------------------------------------------------------
// Integration tests
// ------------------------------------------------------------------

#[tokio::test]
async fn test_text_turn() {
    let script = FakeProvider::text_response("hello world");
    let provider = std::sync::Arc::new(FakeProvider::new(script));
    let agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );

    let mut rx = agent.run("hi".into());
    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev);
    }

    // Should see PartStart, some PartDeltas, PartEnd, MessageEnd
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::Provider(ProviderEvent::PartStart { .. }))));
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::Provider(ProviderEvent::PartDelta { .. }))));
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::Provider(ProviderEvent::PartEnd { .. }))));
    assert!(events
        .iter()
        .any(|e| matches!(e, AgentEvent::Provider(ProviderEvent::MessageEnd { .. }))));

    // Messages should contain user + assistant
    let msgs = agent.messages.lock().await;
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].role, Role::User);
    assert_eq!(msgs[1].role, Role::Assistant);
}

#[tokio::test]
async fn unconfirmed_tool_calls_are_discarded_and_the_partial_reply_is_saved() {
    for finish in [None, Some(Finish::Length), Some(Finish::Error)] {
        let directory = tempfile::tempdir().unwrap();
        let session_id = ulid::Ulid::new();
        let session_key = session_id.to_string();
        let writer = mew_session::Writer::open_at(directory.path(), &session_key)
            .await
            .unwrap();
        let mut script = FakeProvider::text_response("partial reply");
        script.pop();
        let mut tool = FakeProvider::tool_call("echo", "unconfirmed", serde_json::json!({}));
        let mut terminal = tool.pop().unwrap();
        script.extend(tool);
        if let Some(finish) = finish {
            let ProviderEvent::MessageEnd { finish: kind, .. } = &mut terminal else {
                panic!("expected completion");
            };
            *kind = finish;
            script.push(terminal);
        }
        let provider = Arc::new(CapturingProvider::new(vec![script]));
        let agent = Agent::new(
            provider.clone(),
            Arc::new(NopDispatcher),
            Some(writer),
            vec![Arc::new(EchoTool {
                schema: serde_json::json!({"type": "object"}),
                sensitivity: Sensitivity::ReadOnly,
            })],
            Some(session_id),
        );

        let mut events = agent.run("call echo".into());
        let mut terminal_error = None;
        while let Some(event) = events.recv().await {
            match event {
                AgentEvent::ToolStart { .. } => panic!("unconfirmed tool executed for {finish:?}"),
                AgentEvent::Error(error) => terminal_error = Some(error),
                _ => {}
            }
        }
        assert_eq!(provider.captured.lock().unwrap().len(), 1);
        if finish != Some(Finish::Length) {
            assert!(
                terminal_error.is_some(),
                "missing terminal error for {finish:?}"
            );
        }
        let transcript = mew_session::Reader::load_from(directory.path(), &session_key)
            .await
            .unwrap();
        assert_eq!(transcript.len(), 2);
        let assistant = transcript.last().unwrap();
        assert!(matches!(&assistant.parts[..], [Part::Text(part)] if part.text == "partial reply"));
        if finish != Some(Finish::Length) {
            assert!(assistant.assistant.as_ref().unwrap().error.is_some());
        }
    }
}

#[tokio::test]
async fn response_usage_reports_the_same_cost_as_the_saved_message() {
    for (reported, expected) in [(0.0, 0.000_03), (0.125, 0.125)] {
        let mut script = FakeProvider::text_response("response");
        let Some(ProviderEvent::MessageEnd { usage, cost, .. }) = script.last_mut() else {
            panic!("expected completion");
        };
        *usage = Tokens {
            input: 10,
            output: 5,
            ..Tokens::default()
        };
        *cost = reported;
        let mut agent = Agent::new(
            Arc::new(CapturingProvider::new(vec![script])),
            Arc::new(NopDispatcher),
            None,
            vec![],
            None,
        );
        agent.input_price = 2.0;
        agent.output_price = 2.0;

        let mut events = agent.run("hi".into());
        let mut emitted_cost = None;
        while let Some(event) = events.recv().await {
            if let AgentEvent::Provider(ProviderEvent::MessageEnd { cost, .. }) = event {
                emitted_cost = Some(cost);
            }
        }
        let messages = agent.messages.lock().await;
        let stored_cost = messages.last().unwrap().assistant.as_ref().unwrap().cost;
        assert!((stored_cost - expected).abs() < 1e-12);
        assert_eq!(emitted_cost, Some(stored_cost));
    }
}

#[tokio::test]
async fn test_tool_turn_allowed() {
    let script1 = FakeProvider::tool_call("echo", "c1", serde_json::json!({"input": "hi"}));
    let script2 = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script1, script2]));
    let agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );

    let mut rx = agent.run("call echo".into());
    let mut got_permission = false;
    let mut got_tool_start = false;
    let mut got_tool_end = false;

    while let Some(ev) = rx.recv().await {
        let mut should_break = false;
        match ev {
            AgentEvent::PermissionRequest { call, tx } => {
                got_permission = true;
                assert_eq!(call.tool_name, "echo");
                let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
            }
            AgentEvent::ToolStart { call_id } => {
                got_tool_start = true;
                assert_eq!(call_id, "c1");
            }
            AgentEvent::ToolEnd { call_id, success } => {
                got_tool_end = true;
                assert_eq!(call_id, "c1");
                assert!(success);
            }
            AgentEvent::Provider(ProviderEvent::MessageEnd {
                finish: Finish::Stop,
                ..
            }) if got_tool_end => should_break = true,
            _ => {}
        }
        if should_break {
            break;
        }
    }

    assert!(got_permission);
    assert!(got_tool_start);
    assert!(got_tool_end);

    // There should be 4 messages: user, assistant (tool call), user (tool result), assistant (text)
    let msgs = agent.messages.lock().await;
    assert_eq!(msgs.len(), 4);
    assert!(matches!(&msgs[1].parts[0], Part::ToolCall(_)));
    assert!(matches!(&msgs[2].parts[0], Part::ToolResult(_)));
}

#[tokio::test]
async fn test_tool_turn_denied() {
    let script1 = FakeProvider::tool_call("echo", "c1", serde_json::json!({"input": "hi"}));
    let script2 = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script1, script2]));
    let agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );

    let mut rx = agent.run("call echo".into());
    let mut got_permission = false;
    let mut got_tool_start = false;
    let mut got_tool_end = false;

    while let Some(ev) = rx.recv().await {
        let mut should_break = false;
        match ev {
            AgentEvent::PermissionRequest { call, tx } => {
                got_permission = true;
                assert_eq!(call.tool_name, "echo");
                let _ = tx.send(mew_hooks::PermissionDecision::Deny);
            }
            AgentEvent::ToolStart { call_id } => {
                got_tool_start = true;
                assert_eq!(call_id, "c1");
            }
            AgentEvent::ToolEnd { call_id, success } => {
                got_tool_end = true;
                assert_eq!(call_id, "c1");
                assert!(!success);
            }
            AgentEvent::Provider(ProviderEvent::MessageEnd {
                finish: Finish::Stop,
                ..
            }) if got_tool_end => should_break = true,
            _ => {}
        }
        if should_break {
            break;
        }
    }

    assert!(got_permission);
    assert!(got_tool_start);
    assert!(got_tool_end);
}

#[tokio::test]
async fn test_cancelled_tool_turn_appends_tool_results() {
    // If a turn is cancelled while tools are pending, the agent must still
    // append a tool result message for every tool call so the next request to
    // the provider is not rejected for missing tool responses.
    let script = FakeProvider::tool_call("echo", "c1", serde_json::json!({"input": "hi"}));
    let tmp = tempfile::TempDir::new().unwrap();
    let session_id = mew_message::SessionId::new();
    let writer = mew_session::Writer::open_at(tmp.path(), &session_id.to_string())
        .await
        .unwrap();
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script]));
    let agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        Some(writer),
        vec![std::sync::Arc::new(EchoTool::mutating())],
        Some(session_id),
    );

    let cancel = tokio_util::sync::CancellationToken::new();
    let mut rx = agent.run_with_parts("call echo".into(), vec![], Some(cancel.clone()));

    while let Some(ev) = rx.recv().await {
        if let AgentEvent::ToolStart { call_id } = &ev {
            if call_id == "c1" {
                cancel.cancel();
            }
        }
        if matches!(ev, AgentEvent::Error(_)) {
            break;
        }
    }

    let msgs = agent.messages.lock().await;
    assert_eq!(
        msgs.len(),
        3,
        "expected user, assistant tool-call, tool result"
    );
    assert_eq!(msgs[0].role, Role::User);
    assert_eq!(msgs[1].role, Role::Assistant);
    assert!(matches!(&msgs[1].parts[0], Part::ToolCall(_)));
    assert_eq!(msgs[2].role, Role::User);
    assert!(
        matches!(&msgs[2].parts[0], Part::ToolResult(ref tr) if tr.call_id == "c1"),
        "tool result should reference the call_id"
    );
    let expected = msgs.clone();
    drop(msgs);
    let persisted = mew_session::Reader::load_from(tmp.path(), &session_id.to_string())
        .await
        .unwrap();
    assert_eq!(
        persisted, expected,
        "aborted tool states must survive reload"
    );
}

#[tokio::test]
async fn test_retired_persona_tools_return_errors_without_blocking() {
    for tool_name in ["handoff_plan", "switch_persona"] {
        let dir = tempfile::tempdir().unwrap();
        let plan = dir.path().join("PLAN.md");
        tokio::fs::write(&plan, "# Plan\n\nKeep planning explicit.")
            .await
            .unwrap();
        let provider = Arc::new(CapturingProvider::new(vec![
            FakeProvider::tool_call(tool_name, "retired-call", serde_json::json!({})),
            FakeProvider::text_response("The plan is ready."),
        ]));
        let mut agent = Agent::new(
            provider.clone(),
            Arc::new(NopDispatcher),
            None,
            vec![],
            None,
        );
        agent.set_plan_path(plan.clone());
        agent.set_personas(mew_personas::builtin_defaults());
        let personas = mew_personas::builtin_defaults();
        agent.apply_persona(personas.iter().find(|p| p.name == "planner").unwrap());

        let mut rx = agent.run("finish planning".into());
        let mut tool_success = None;
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while let Some(event) = rx.recv().await {
                match event {
                    AgentEvent::ToolEnd { call_id, success } if call_id == "retired-call" => {
                        tool_success = Some(success);
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("retired tools must not block the turn");

        assert_eq!(tool_success, Some(false));
        assert_eq!(agent.persona_name.as_deref(), Some("planner"));
        assert_eq!(
            tokio::fs::read_to_string(plan).await.unwrap(),
            "# Plan\n\nKeep planning explicit."
        );
        let messages = agent.messages.lock().await;
        assert!(messages.iter().flat_map(|m| &m.parts).any(|part| {
            matches!(part, Part::ToolCall(tc) if tc.tool_name == tool_name && matches!(tc.state, ToolState::Error(_)))
        }));
        assert!(messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(|part| { matches!(part, Part::Text(text) if text.text == "The plan is ready.") }));
        assert_eq!(provider.captured.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn test_planner_writes_plan_and_finishes_without_changing_persona() {
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("PLAN.md");
    let content = "# Goal\n\n1. make a focused change\n2. verify the behavior";
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "write_plan",
            "plan-call",
            serde_json::json!({"content": content}),
        ),
        FakeProvider::text_response("The plan is ready for review."),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::write_plan::WritePlan::new(
            plan.display().to_string(),
        ))],
        None,
    );
    agent.set_plan_path(plan.clone());
    let personas = mew_personas::builtin_defaults();
    agent.apply_persona(personas.iter().find(|p| p.name == "planner").unwrap());

    let mut rx = agent.run("plan the change".into());
    while let Some(event) = rx.recv().await {
        assert!(
            !matches!(event, AgentEvent::Error(_)),
            "planning failed: {event:?}"
        );
    }

    assert_eq!(tokio::fs::read_to_string(plan).await.unwrap(), content);
    assert_eq!(agent.persona_name.as_deref(), Some("planner"));
    let requests = provider.captured.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests.iter() {
        assert!(!request.system.contains("handoff_plan"));
        assert!(!request.system.contains("switch_persona"));
    }
    drop(requests);
    agent.apply_persona(personas.iter().find(|p| p.name == "builder").unwrap());
    assert_eq!(agent.persona_name.as_deref(), Some("builder"));
    agent.clear_persona();
    assert!(agent.persona_name.is_none());
}

#[tokio::test]
async fn test_saved_retired_tool_history_can_resume() {
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "resumed",
    )]));
    let agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let message_id = ulid::Ulid::new();
    let result_message_id = ulid::Ulid::new();
    let mut calls = Vec::new();
    let mut results = Vec::new();
    for tool_name in ["handoff_plan", "switch_persona"] {
        let base = PartBase {
            id: ulid::Ulid::new(),
            message_id,
            session_id: agent.session_id,
        };
        calls.push(Part::ToolCall(ToolCallPart {
            base,
            tool_name: tool_name.into(),
            call_id: tool_name.into(),
            state: ToolState::Completed(ToolStateCompleted {
                input: serde_json::json!({"persona": "builder"}),
                output: "Plan approved. Queued switch to 'builder' at end of turn.".into(),
                metadata: None,
                diff: None,
                images: vec![],
                time: ToolTime {
                    start: 1,
                    end: Some(2),
                },
            }),
            raw_input: String::new(),
        }));
        results.push(Part::ToolResult(ToolResultPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: result_message_id,
                session_id: agent.session_id,
            },
            call_id: tool_name.into(),
        }));
    }
    let saved = vec![
        Message {
            id: message_id,
            session_id: agent.session_id,
            role: Role::Assistant,
            parts: calls,
            time: Time {
                created: 1,
                completed: Some(2),
            },
            assistant: None,
        },
        Message {
            id: result_message_id,
            session_id: agent.session_id,
            role: Role::User,
            parts: results,
            time: Time {
                created: 2,
                completed: Some(2),
            },
            assistant: None,
        },
    ];
    let encoded = serde_json::to_string(&saved).unwrap();
    let history: Vec<Message> = serde_json::from_str(&encoded).unwrap();
    assert_eq!(history, saved);
    agent.load_messages(history).await;

    let mut rx = agent.run("continue the conversation".into());
    while let Some(event) = rx.recv().await {
        assert!(
            !matches!(event, AgentEvent::Error(_)),
            "resume failed: {event:?}"
        );
    }

    let requests = provider.captured.lock().unwrap();
    assert_eq!(&requests[0].messages[..2], saved.as_slice());
    assert!(agent.persona_name.is_none());
}

#[tokio::test]
async fn test_cancellation_during_stream() {
    let script = FakeProvider::text_response("a very long response that takes time");
    let provider = std::sync::Arc::new(FakeProvider::new(script));
    let agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );

    // Pass the agent's own cancel token so cancelling it propagates to the
    // turn. (run_with_parts creates a fresh token when passed None, which
    // would not be reachable from the agent's permanent cancel_token.)
    let mut rx = agent.run_with_parts("hi".into(), vec![], Some(agent.cancel_token.clone()));
    // Cancel immediately.
    agent.cancel_token.cancel();

    let mut got_error = false;
    while let Some(ev) = rx.recv().await {
        if matches!(ev, AgentEvent::Error(ref msg) if msg == "aborted") {
            got_error = true;
            break;
        }
    }

    assert!(got_error);

    // At minimum the user message should be persisted.
    let msgs = agent.messages.lock().await;
    assert!(!msgs.is_empty());
    assert_eq!(msgs[0].role, Role::User);
}

#[tokio::test]
async fn test_guidance_injected_into_running_turn() {
    // Script 1: a tool call, so the turn continues. Script 2: a text response
    // that ends the turn. The blocking tool lets us inject guidance while the
    // tool call is in flight, i.e. before the second provider request is built.
    let tool_call = FakeProvider::tool_call("blocking", "c1", serde_json::json!({"input": "hi"}));
    let done = FakeProvider::text_response("done");
    let provider = Arc::new(CapturingProvider::new(vec![tool_call, done]));
    let (tool, mut started_rx, release_tx) = BlockingTool::new();
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![tool],
        None,
    );
    agent.set_permission_engine(Arc::new(mew_config::permissions::PermissionEngine::new(
        vec![],
    )));

    let mut rx = agent.run("call the tool".into());
    // Wait until the tool call is executing (turn loop is between requests).
    // Auto-allow any permission request that precedes the tool execution.
    loop {
        tokio::select! {
            started = started_rx.recv() => {
                assert!(started.is_some(), "tool start signal dropped");
                break;
            }
            ev = rx.recv() => match ev {
                Some(AgentEvent::PermissionRequest { tx, .. }) => {
                    let _ = tx.send(mew_hooks::PermissionDecision::AllowSession);
                }
                Some(_) => {}
                None => panic!("turn ended before the tool started"),
            },
        }
    }
    // Inject guidance while the turn is mid-flight.
    agent.enqueue_guidance("steer now".into()).await;
    // Release the tool so the turn can build its next request.
    release_tx.send(()).await.unwrap();

    while let Some(ev) = rx.recv().await {
        if matches!(ev, AgentEvent::Provider(ProviderEvent::MessageEnd { finish, .. })
            if finish == Finish::Stop)
        {
            break;
        }
    }

    let captured = provider.captured.lock().unwrap();
    assert!(captured.len() >= 2, "expected at least two requests");
    let second = &captured[1];
    let has_guidance = second.messages.iter().any(|m| {
        m.parts.iter().any(|p| {
            matches!(
                p,
                Part::Text(TextPart { text, synthetic: true, .. }) if text.contains("steer now")
            )
        })
    });
    assert!(has_guidance, "guidance should appear in the next request");
    // The guidance should be a user message.
    assert!(second.messages.iter().any(|m| m.role == Role::User));
}

#[tokio::test]
async fn test_guidance_queued_before_turn_is_included_in_first_request() {
    let done = FakeProvider::text_response("done");
    let provider = Arc::new(CapturingProvider::new(vec![done]));
    let agent = Arc::new(Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    ));

    agent.enqueue_guidance("lead with this".into()).await;
    let mut rx = agent.run("hello".into());
    while let Some(ev) = rx.recv().await {
        if matches!(ev, AgentEvent::Provider(ProviderEvent::MessageEnd { finish, .. })
            if finish == Finish::Stop)
        {
            break;
        }
    }

    let captured = provider.captured.lock().unwrap();
    let first = &captured[0];
    let has_guidance = first.messages.iter().any(|m| {
        m.parts.iter().any(|p| {
            matches!(
                p,
                Part::Text(TextPart { text, synthetic: true, .. }) if text.contains("lead with this")
            )
        })
    });
    assert!(
        has_guidance,
        "pre-queued guidance should be in the first request"
    );
}

#[tokio::test]
async fn test_permission_engine_allow_rule() {
    let script1 = FakeProvider::tool_call("echo", "c1", serde_json::json!({"input": "hi"}));
    let script2 = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script1, script2]));

    let mut agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );
    agent.set_permission_engine(std::sync::Arc::new(
        mew_config::permissions::PermissionEngine::new(vec![]),
    ));

    let mut rx = agent.run("call two echos".into());
    let mut permissions_prompted = 0;

    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::PermissionRequest { tx, .. } => {
                permissions_prompted += 1;
                let decision = if permissions_prompted == 1 {
                    mew_hooks::PermissionDecision::AllowSession
                } else {
                    mew_hooks::PermissionDecision::AllowOnce
                };
                let _ = tx.send(decision);
            }
            AgentEvent::ToolEnd { .. } => {}
            AgentEvent::Provider(ProviderEvent::MessageEnd {
                finish: Finish::Stop,
                ..
            }) => break,
            _ => {}
        }
    }

    assert_eq!(
        permissions_prompted, 1,
        "AllowSession should skip second prompt within same turn"
    );
}

#[tokio::test]
async fn test_multi_tool_call_turn() {
    // Provider returns two tool calls in one turn
    let script1 = vec![
        mew_provider::ProviderEvent::PartStart {
            part: Part::ToolCall(ToolCallPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: ulid::Ulid::new(),
                    session_id: ulid::Ulid::new(),
                },
                tool_name: "echo".into(),
                call_id: "c1".into(),
                state: ToolState::Pending(ToolStatePending {
                    input: serde_json::json!({"input": "first"}),
                    time: ToolTime {
                        start: 0,
                        end: None,
                    },
                }),
                raw_input: String::new(),
            }),
        },
        mew_provider::ProviderEvent::PartEnd {
            part_id: ulid::Ulid::new(),
        },
        mew_provider::ProviderEvent::PartStart {
            part: Part::ToolCall(ToolCallPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: ulid::Ulid::new(),
                    session_id: ulid::Ulid::new(),
                },
                tool_name: "echo".into(),
                call_id: "c2".into(),
                state: ToolState::Pending(ToolStatePending {
                    input: serde_json::json!({"input": "second"}),
                    time: ToolTime {
                        start: 0,
                        end: None,
                    },
                }),
                raw_input: String::new(),
            }),
        },
        mew_provider::ProviderEvent::PartEnd {
            part_id: ulid::Ulid::new(),
        },
        mew_provider::ProviderEvent::MessageEnd {
            finish: Finish::ToolUse,
            usage: Tokens::default(),
            cost: 0.0,
        },
    ];
    let script2 = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script1, script2]));

    let agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );

    let mut rx = agent.run("call two echos".into());
    let mut tool_ends = 0;

    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::PermissionRequest { tx, .. } => {
                let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
            }
            AgentEvent::ToolEnd { .. } => {
                tool_ends += 1;
            }
            AgentEvent::Provider(ProviderEvent::MessageEnd {
                finish: Finish::Stop,
                ..
            }) => break,
            _ => {}
        }
    }

    assert_eq!(tool_ends, 2, "should execute both tools");

    let msgs = agent.messages.lock().await;
    assert_eq!(msgs.len(), 4); // user, assistant (2 tools), user (2 results), assistant
}

#[tokio::test]
async fn test_permission_engine_session_allow() {
    let script = vec![
        mew_provider::ProviderEvent::PartStart {
            part: Part::ToolCall(ToolCallPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: ulid::Ulid::new(),
                    session_id: ulid::Ulid::new(),
                },
                tool_name: "echo".into(),
                call_id: "c1".into(),
                state: ToolState::Pending(ToolStatePending {
                    input: serde_json::json!({"input": "first"}),
                    time: ToolTime {
                        start: 0,
                        end: None,
                    },
                }),
                raw_input: String::new(),
            }),
        },
        mew_provider::ProviderEvent::PartEnd {
            part_id: ulid::Ulid::new(),
        },
        mew_provider::ProviderEvent::PartStart {
            part: Part::ToolCall(ToolCallPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: ulid::Ulid::new(),
                    session_id: ulid::Ulid::new(),
                },
                tool_name: "echo".into(),
                call_id: "c2".into(),
                state: ToolState::Pending(ToolStatePending {
                    input: serde_json::json!({"input": "second"}),
                    time: ToolTime {
                        start: 0,
                        end: None,
                    },
                }),
                raw_input: String::new(),
            }),
        },
        mew_provider::ProviderEvent::PartEnd {
            part_id: ulid::Ulid::new(),
        },
        mew_provider::ProviderEvent::MessageEnd {
            finish: Finish::ToolUse,
            usage: Tokens::default(),
            cost: 0.0,
        },
    ];
    let script2 = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script, script2]));

    let mut agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );
    agent.set_permission_engine(std::sync::Arc::new(
        mew_config::permissions::PermissionEngine::new(vec![]),
    ));

    let mut rx = agent.run("call two echos".into());
    let mut permissions_prompted = 0;

    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::PermissionRequest { tx, .. } => {
                permissions_prompted += 1;
                let decision = if permissions_prompted == 1 {
                    mew_hooks::PermissionDecision::AllowSession
                } else {
                    mew_hooks::PermissionDecision::AllowOnce
                };
                let _ = tx.send(decision);
            }
            AgentEvent::ToolEnd { .. } => {}
            AgentEvent::Provider(ProviderEvent::MessageEnd {
                finish: Finish::Stop,
                ..
            }) => break,
            _ => {}
        }
    }

    assert_eq!(
        permissions_prompted, 1,
        "AllowSession should skip second prompt within same turn"
    );
}

// ------------------------------------------------------------------
// Workspace-escape tier integration
//
// The escape tier sits between deny rules and the Permissive short-circuit.
// A bash command that reads a path outside `workspace_roots` must escalate
// to `Prompt` even in Permissive mode (which would otherwise auto-allow
// Mutating tools). This regression covers that path end-to-end through
// `agent.run()` rather than only via the engine's unit tests.
// ------------------------------------------------------------------

#[tokio::test]
async fn test_workspace_escape_tier_prompts_in_permissive_mode() {
    use mew_config::permissions::PermissionEngine;
    use mew_hooks::PermissionMode;
    use mew_tools::tools::bash::Bash;

    let dir = tempfile::tempdir().unwrap();
    let workspace_root = dir.path().to_path_buf();

    // Provider emits a bash tool call whose command reads a path outside
    // the workspace, then a final text response.
    let bash_call = FakeProvider::tool_call(
        "bash",
        "c1",
        serde_json::json!({"command": "cat /etc/passwd"}),
    );
    let done = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![bash_call, done]));

    // Build the engine with the workspace root + Permissive mode. Permissive
    // would normally auto-allow Mutating tools, but the escape tier must
    // short-circuit to Prompt *before* the Permissive branch fires.
    let engine = PermissionEngine::new(vec![])
        .with_workspace_roots(vec![workspace_root.clone()], workspace_root.clone());
    let engine = engine.with_mode(PermissionMode::Permissive);

    let mut agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(Bash)],
        None,
    );
    agent.set_permission_engine(std::sync::Arc::new(engine));

    let mut rx = agent.run("read /etc/passwd".into());
    let mut got_prompt = false;
    let mut tool_started = false;

    while let Some(ev) = rx.recv().await {
        let mut should_break = false;
        match ev {
            AgentEvent::PermissionRequest { call, tx } => {
                got_prompt = true;
                assert_eq!(call.tool_name, "bash");
                // Approve so the tool runs and the turn can complete.
                let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
            }
            AgentEvent::ToolStart { .. } => tool_started = true,
            AgentEvent::Provider(ProviderEvent::MessageEnd {
                finish: Finish::Stop,
                ..
            }) if got_prompt && tool_started => should_break = true,
            _ => {}
        }
        if should_break {
            break;
        }
    }

    assert!(
        got_prompt,
        "escape tier must escalate to PermissionRequest even in Permissive mode"
    );
    assert!(
        tool_started,
        "after approval the bash tool must still execute"
    );
}

#[tokio::test]
async fn test_workspace_escape_tier_disabled_when_roots_empty() {
    // The escape tier is opt-in: empty `workspace_roots` disables it, so
    // `cat /etc/passwd` falls through to the normal permission flow.
    use mew_config::permissions::PermissionEngine;
    use mew_hooks::PermissionMode;
    use mew_tools::tools::bash::Bash;

    let bash_call = FakeProvider::tool_call(
        "bash",
        "c1",
        serde_json::json!({"command": "cat /etc/passwd"}),
    );
    let done = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![bash_call, done]));

    // Permissive mode + no workspace_roots: bash is Dangerous, but Permissive
    // for Mutating tools... actually bash is Dangerous. Permissive still
    // prompts on Dangerous. Use Standard mode + an allow rule to confirm
    // the escape tier is the only thing that escalates.
    let engine = PermissionEngine::new(vec![mew_config::permissions::PermissionRule {
        tool: "bash".into(),
        decision: mew_config::permissions::RuleDecision::Allow,
        r#match: mew_config::permissions::MatchConditions::default(),
    }])
    .with_mode(PermissionMode::Standard);

    let mut agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(Bash)],
        None,
    );
    agent.set_permission_engine(std::sync::Arc::new(engine));

    let mut rx = agent.run("read /etc/passwd".into());
    let mut got_prompt = false;
    let mut tool_started = false;

    while let Some(ev) = rx.recv().await {
        let mut should_break = false;
        match ev {
            AgentEvent::PermissionRequest { call: _, tx } => {
                got_prompt = true;
                let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
            }
            AgentEvent::ToolStart { .. } => tool_started = true,
            AgentEvent::Provider(ProviderEvent::MessageEnd {
                finish: Finish::Stop,
                ..
            }) if got_prompt && tool_started => should_break = true,
            _ => {}
        }
        if should_break {
            break;
        }
    }

    assert!(
        !got_prompt,
        "with empty workspace_roots and an Allow rule, no PermissionRequest should fire"
    );
    assert!(tool_started, "tool must still execute after the allow rule");
}

// ------------------------------------------------------------------
// Streaming tool-call argument reconciliation
//
// Regression: streamed deltas accumulated into `raw_input`, but
// `state.input` stayed at `Value::Null` for the entire streaming window,
// so the session JSONL, tool execution, and subagent dispatcher all saw a
// null/empty input.
// ------------------------------------------------------------------

#[test]
fn test_reconcile_tool_call_input_parses_streamed_arguments() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let session_id = agent.session_id;
    let msg_id = ulid::Ulid::new();
    let part_id = ulid::Ulid::new();
    let now = chrono::Utc::now().timestamp_millis();

    let mut msg = Message {
        id: msg_id,
        session_id,
        role: Role::Assistant,
        parts: vec![Part::ToolCall(ToolCallPart {
            base: PartBase {
                id: part_id,
                message_id: msg_id,
                session_id,
            },
            tool_name: "subagent_start".into(),
            call_id: "c1".into(),
            state: ToolState::Pending(ToolStatePending {
                input: serde_json::Value::Null,
                time: ToolTime {
                    start: now,
                    end: None,
                },
            }),
            raw_input: r#"{"name":"explore","prompt":"what is the repo vibe?"}"#.into(),
        })],
        time: Time {
            created: now,
            completed: None,
        },
        assistant: None,
    };

    agent.reconcile_tool_call_input(&mut msg, part_id);

    let Part::ToolCall(tc) = &msg.parts[0] else {
        panic!("expected tool call part");
    };
    assert_eq!(
        tc.state.input(),
        &serde_json::json!({"name": "explore", "prompt": "what is the repo vibe?"}),
        "state.input should be parsed from raw_input at PartEnd"
    );
}

#[test]
fn test_reconcile_tool_call_input_leaves_other_parts_alone() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let session_id = agent.session_id;
    let msg_id = ulid::Ulid::new();
    let target_id = ulid::Ulid::new();
    let other_id = ulid::Ulid::new();
    let now = chrono::Utc::now().timestamp_millis();

    let mut msg = Message {
        id: msg_id,
        session_id,
        role: Role::Assistant,
        parts: vec![
            Part::Text(mew_message::TextPart {
                base: PartBase {
                    id: other_id,
                    message_id: msg_id,
                    session_id,
                },
                text: "hello".into(),
                synthetic: false,
            }),
            Part::ToolCall(ToolCallPart {
                base: PartBase {
                    id: target_id,
                    message_id: msg_id,
                    session_id,
                },
                tool_name: "echo".into(),
                call_id: "c1".into(),
                state: ToolState::Pending(ToolStatePending {
                    input: serde_json::Value::Null,
                    time: ToolTime {
                        start: now,
                        end: None,
                    },
                }),
                raw_input: r#"{"input":"hi"}"#.into(),
            }),
        ],
        time: Time {
            created: now,
            completed: None,
        },
        assistant: None,
    };

    let phantom = ulid::Ulid::new();
    agent.reconcile_tool_call_input(&mut msg, phantom);

    let Part::ToolCall(tc) = &msg.parts[1] else {
        panic!("expected tool call part");
    };
    assert_eq!(
        tc.state.input(),
        &serde_json::Value::Null,
        "unrelated reconcile call should not touch other parts"
    );

    agent.reconcile_tool_call_input(&mut msg, target_id);
    let Part::ToolCall(tc) = &msg.parts[1] else {
        panic!("expected tool call part");
    };
    assert_eq!(tc.state.input(), &serde_json::json!({"input": "hi"}));
}

#[test]
fn test_reconcile_tool_call_input_no_op_on_empty_raw_input() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let session_id = agent.session_id;
    let msg_id = ulid::Ulid::new();
    let part_id = ulid::Ulid::new();
    let now = chrono::Utc::now().timestamp_millis();

    let mut msg = Message {
        id: msg_id,
        session_id,
        role: Role::Assistant,
        parts: vec![Part::ToolCall(ToolCallPart {
            base: PartBase {
                id: part_id,
                message_id: msg_id,
                session_id,
            },
            tool_name: "echo".into(),
            call_id: "c1".into(),
            state: ToolState::Pending(ToolStatePending {
                input: serde_json::Value::Null,
                time: ToolTime {
                    start: now,
                    end: None,
                },
            }),
            raw_input: String::new(),
        })],
        time: Time {
            created: now,
            completed: None,
        },
        assistant: None,
    };

    agent.reconcile_tool_call_input(&mut msg, part_id);

    let Part::ToolCall(tc) = &msg.parts[0] else {
        panic!("expected tool call part");
    };
    assert_eq!(
        tc.state.input(),
        &serde_json::Value::Null,
        "empty raw_input should not overwrite a Null state with anything else"
    );
}

#[tokio::test]
async fn test_streaming_tool_call_appends_with_parsed_input() {
    let part_id = ulid::Ulid::new();
    let script = vec![
        mew_provider::ProviderEvent::PartStart {
            part: Part::ToolCall(ToolCallPart {
                base: PartBase {
                    id: part_id,
                    message_id: ulid::Ulid::new(),
                    session_id: ulid::Ulid::new(),
                },
                tool_name: "echo".into(),
                call_id: "c1".into(),
                state: ToolState::Pending(ToolStatePending {
                    input: serde_json::Value::Null,
                    time: ToolTime {
                        start: 0,
                        end: None,
                    },
                }),
                raw_input: String::new(),
            }),
        },
        mew_provider::ProviderEvent::PartDelta {
            part_id,
            field: "arguments",
            delta: "{\"input\":\"".into(),
        },
        mew_provider::ProviderEvent::PartDelta {
            part_id,
            field: "arguments",
            delta: "hel".into(),
        },
        mew_provider::ProviderEvent::PartDelta {
            part_id,
            field: "arguments",
            delta: "lo\"}".into(),
        },
        mew_provider::ProviderEvent::PartEnd { part_id },
        mew_provider::ProviderEvent::MessageEnd {
            finish: Finish::ToolUse,
            usage: Tokens::default(),
            cost: 0.0,
        },
    ];
    let script2 = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script, script2]));

    let agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );

    let mut rx = agent.run("call echo".into());
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::Provider(ProviderEvent::MessageEnd {
            finish: Finish::Stop,
            ..
        }) = ev
        {
            break;
        }
    }

    let msgs = agent.messages.lock().await;
    let assistant = msgs
        .iter()
        .find(|m| m.role == Role::Assistant)
        .expect("expected an assistant message");
    let tool_call = assistant
        .parts
        .iter()
        .find_map(|p| match p {
            Part::ToolCall(tc) => Some(tc),
            _ => None,
        })
        .expect("expected a tool call part");
    assert_eq!(
        tool_call.state.input(),
        &serde_json::json!({"input": "hello"}),
        "after stream ends, state.input must be the parsed arguments, not Null"
    );
    assert!(
        tool_call.raw_input.is_empty(),
        "raw_input should be cleared once parsed into state.input"
    );
}

// ------------------------------------------------------------------
// apply_todo_op: the tool-handler dispatch layer
// ------------------------------------------------------------------

#[tokio::test]
async fn test_todo_create_through_handler() {
    let mut list = crate::TodoList::new();
    let note = crate::tools::apply_todo_op(
        "todo_create",
        &serde_json::json!({
            "todos": [
                { "content": "write tests" },
                { "content": "ship it", "depends_on": [1] }
            ]
        }),
        &mut list,
    )
    .expect("create should succeed");
    assert!(note.contains("created #1, #2"));
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.get(2).unwrap().depends_on, vec![1]);
}

#[tokio::test]
async fn test_todo_create_drops_unknown_deps_with_note() {
    let mut list = crate::TodoList::new();
    let note = crate::tools::apply_todo_op(
        "todo_create",
        &serde_json::json!({ "todos": [{ "content": "x", "depends_on": [99] }] }),
        &mut list,
    )
    .unwrap();
    assert!(note.contains("dropped"), "{}", note);
    assert!(list.get(1).unwrap().depends_on.is_empty());
}

#[tokio::test]
async fn test_todo_complete_enforces_deps_through_handler() {
    let mut list = crate::TodoList::new();
    crate::tools::apply_todo_op(
        "todo_create",
        &serde_json::json!({ "todos": [{ "content": "base" }, { "content": "child", "depends_on": [1] }] }),
        &mut list,
    )
    .unwrap();
    let err =
        crate::tools::apply_todo_op("todo_complete", &serde_json::json!({ "id": 2 }), &mut list)
            .unwrap_err();
    assert!(err.contains("depends on #1"));
    assert_eq!(list.get(2).unwrap().status, crate::TodoStatus::Pending);
}

#[tokio::test]
async fn test_todo_delete_enforces_dependents_through_handler() {
    let mut list = crate::TodoList::new();
    crate::tools::apply_todo_op(
        "todo_create",
        &serde_json::json!({ "todos": [{ "content": "base" }, { "content": "child", "depends_on": [1] }] }),
        &mut list,
    )
    .unwrap();
    let err =
        crate::tools::apply_todo_op("todo_delete", &serde_json::json!({ "id": 1 }), &mut list)
            .unwrap_err();
    assert!(err.contains("depend on it"));
    assert_eq!(list.items.len(), 2);
}

#[tokio::test]
async fn test_todo_update_status_change() {
    let mut list = crate::TodoList::new();
    crate::tools::apply_todo_op(
        "todo_create",
        &serde_json::json!({ "todos": [{ "content": "task" }] }),
        &mut list,
    )
    .unwrap();
    crate::tools::apply_todo_op(
        "todo_update",
        &serde_json::json!({ "id": 1, "status": "in_progress" }),
        &mut list,
    )
    .unwrap();
    assert_eq!(list.get(1).unwrap().status, crate::TodoStatus::InProgress);
}

#[tokio::test]
async fn test_todo_update_to_done_enforces_deps() {
    let mut list = crate::TodoList::new();
    crate::tools::apply_todo_op(
        "todo_create",
        &serde_json::json!({ "todos": [{ "content": "base" }, { "content": "child", "depends_on": [1] }] }),
        &mut list,
    )
    .unwrap();
    let err = crate::tools::apply_todo_op(
        "todo_update",
        &serde_json::json!({ "id": 2, "status": "done" }),
        &mut list,
    )
    .unwrap_err();
    assert!(err.contains("depends on #1"));
}

#[tokio::test]
async fn test_todo_update_rejects_empty_change() {
    let mut list = crate::TodoList::new();
    crate::tools::apply_todo_op(
        "todo_create",
        &serde_json::json!({ "todos": [{ "content": "task" }] }),
        &mut list,
    )
    .unwrap();
    let err =
        crate::tools::apply_todo_op("todo_update", &serde_json::json!({ "id": 1 }), &mut list)
            .unwrap_err();
    assert!(err.contains("nothing to update"));
}

#[tokio::test]
async fn test_todo_list_returns_render() {
    let mut list = crate::TodoList::new();
    crate::tools::apply_todo_op(
        "todo_create",
        &serde_json::json!({ "todos": [{ "content": "only item" }] }),
        &mut list,
    )
    .unwrap();
    // apply_todo_op returns an empty note for list; the handler appends render.
    let note = crate::tools::apply_todo_op("todo_list", &serde_json::json!({}), &mut list).unwrap();
    assert!(
        note.is_empty(),
        "list op returns empty note; handler adds the render"
    );
}

#[tokio::test]
async fn test_todo_create_missing_todos_errors() {
    let mut list = crate::TodoList::new();
    let err =
        crate::tools::apply_todo_op("todo_create", &serde_json::json!({}), &mut list).unwrap_err();
    assert!(err.contains("todos"));
}

#[tokio::test]
async fn test_todo_complete_missing_id_errors() {
    let mut list = crate::TodoList::new();
    let err = crate::tools::apply_todo_op("todo_complete", &serde_json::json!({}), &mut list)
        .unwrap_err();
    assert!(err.contains("id"));
}

// ------------------------------------------------------------------
// Persona tests
// ------------------------------------------------------------------

#[test]
fn test_apply_persona_sets_prompt_and_tool_filter() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    let persona = mew_personas::Persona {
        name: "researcher".into(),
        description: "read-only".into(),
        body: "You are a researcher.".into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: None,
            tools: Some(vec!["read".into(), "grep".into(), "glob".into()]),
            ..Default::default()
        },
    };
    agent.apply_persona(&persona);
    assert_eq!(agent.persona_name.as_deref(), Some("researcher"));
    assert_eq!(
        agent.persona_prompt.as_deref(),
        Some("You are a researcher.")
    );
    let active = agent.active_tool_names.as_ref().unwrap();
    assert!(active.contains("read"));
    assert!(active.contains("grep"));
    assert!(!active.contains("bash"));
}

#[test]
fn test_apply_persona_with_model_pin_returns_model() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    let persona = mew_personas::Persona {
        name: "executor".into(),
        description: "writes code".into(),
        body: "You execute.".into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: Some("z-ai/glm-4.5-air".into()),
            tools: None,
            ..Default::default()
        },
    };
    let pinned = agent.apply_persona(&persona);
    assert_eq!(pinned.as_deref(), Some("z-ai/glm-4.5-air"));
    assert!(agent.active_tool_names.is_none());
}

#[test]
fn test_clear_persona_resets_state() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    let persona = mew_personas::Persona {
        name: "researcher".into(),
        description: "".into(),
        body: "body".into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: None,
            tools: Some(vec!["read".into()]),
            ..Default::default()
        },
    };
    agent.apply_persona(&persona);
    assert!(agent.persona_name.is_some());
    assert!(agent.active_tool_names.is_some());

    agent.clear_persona();
    assert!(agent.persona_name.is_none());
    assert!(agent.persona_prompt.is_none());
    assert!(agent.active_tool_names.is_none());
}

#[test]
fn test_apply_persona_with_tools_deny() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    let persona = mew_personas::Persona {
        name: "researcher".into(),
        description: "read-only".into(),
        body: "body".into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: None,
            tools: None, // allowlist is None = all tools
            tools_deny: Some(vec!["bash".into(), "write".into()]),
            skills: None,
            ..Default::default()
        },
    };
    agent.apply_persona(&persona);
    // Denylist is populated even though the allowlist is None.
    assert!(agent.active_tool_names.is_none());
    assert!(agent.denied_tool_names.contains("bash"));
    assert!(agent.denied_tool_names.contains("write"));
    assert!(!agent.denied_tool_names.contains("read"));
}

#[test]
fn test_clear_persona_resets_denylist() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    let persona = mew_personas::Persona {
        name: "p".into(),
        description: "".into(),
        body: "".into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: None,
            tools: None,
            tools_deny: Some(vec!["bash".into()]),
            skills: None,
            ..Default::default()
        },
    };
    agent.apply_persona(&persona);
    assert!(!agent.denied_tool_names.is_empty());
    agent.clear_persona();
    assert!(agent.denied_tool_names.is_empty());
}

#[tokio::test]
async fn test_apply_persona_with_skills_filter_updates_shared_arc() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    let persona = mew_personas::Persona {
        name: "reviewer".into(),
        description: "code review".into(),
        body: "".into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: None,
            tools: None,
            tools_deny: None,
            skills: Some(vec!["git-release".into(), "code-review".into()]),
            ..Default::default()
        },
    };
    agent.apply_persona(&persona);
    // The shared filter Arc reflects the persona's allowlist.
    let guard = agent.skill_filter.read().await;
    let set = guard.as_ref().expect("filter should be set");
    assert!(set.contains("git-release"));
    assert!(set.contains("code-review"));
    assert!(!set.contains("unrelated-skill"));
}

#[test]
fn test_set_skills_rebuilds_system_with_filter() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    agent.set_system("base prompt.".into());
    let skills = vec![
        mew_skills::Skill {
            name: "git-release".into(),
            description: "Create a release".into(),
            body: "...".into(),
            path: std::path::PathBuf::new(),
            template: false,
        },
        mew_skills::Skill {
            name: "code-review".into(),
            description: "Review code".into(),
            path: std::path::PathBuf::new(),
            body: "...".into(),
            template: false,
        },
    ];
    agent.set_skills(skills);
    // No filter yet — both skills appear in the system prompt.
    assert!(agent.system.contains("git-release"));
    assert!(agent.system.contains("code-review"));
}

#[tokio::test]
async fn system_prompt_refresh_waits_for_compaction_when_retention_is_unknown() {
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response("first"),
        FakeProvider::text_response("second"),
        FakeProvider::text_response("third"),
        FakeProvider::text_response("fourth"),
        FakeProvider::text_response("fifth"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.set_system("base prompt".into());
    agent.compaction_summarize_with_llm = false;

    let skill_a = mew_skills::Skill {
        name: "skill-a".into(),
        description: "first skill".into(),
        body: "...".into(),
        path: std::path::PathBuf::new(),
        template: false,
    };
    let skill_b = mew_skills::Skill {
        name: "skill-b".into(),
        description: "second skill".into(),
        body: "...".into(),
        path: std::path::PathBuf::new(),
        template: false,
    };

    agent.set_skills(vec![skill_a]);
    let mut rx = agent.run("first turn".into());
    while let Some(event) = rx.recv().await {
        if matches!(
            event,
            AgentEvent::Provider(ProviderEvent::MessageEnd { .. })
        ) {
            break;
        }
    }

    agent.set_skills(vec![skill_b]);
    let mut rx = agent.run("second turn".into());
    while let Some(event) = rx.recv().await {
        if matches!(
            event,
            AgentEvent::Provider(ProviderEvent::MessageEnd { .. })
        ) {
            break;
        }
    }

    agent.keep_turns = 0;
    agent.force_compact().await;
    let mut rx = agent.run("third turn".into());
    while let Some(event) = rx.recv().await {
        if matches!(
            event,
            AgentEvent::Provider(ProviderEvent::MessageEnd { .. })
        ) {
            break;
        }
    }

    {
        let requests = provider.captured.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].system.contains("skill-a"));
        assert!(requests[1].system.contains("skill-a"));
        assert!(!requests[1].system.contains("skill-b"));
        assert!(requests[2].system.contains("skill-b"));
        assert!(!requests[2].system.contains("skill-a"));
    }

    agent.keep_turns = 4;
    agent.set_skills(vec![mew_skills::Skill {
        name: "skill-c".into(),
        description: "third skill".into(),
        body: "...".into(),
        path: std::path::PathBuf::new(),
        template: false,
    }]);
    let mut rx = agent.run("fourth turn".into());
    while let Some(event) = rx.recv().await {
        if matches!(
            event,
            AgentEvent::Provider(ProviderEvent::MessageEnd { .. })
        ) {
            break;
        }
    }

    {
        let requests = provider.captured.lock().unwrap();
        assert!(requests[3].system.contains("skill-b"));
        assert!(!requests[3].system.contains("skill-c"));
    }

    agent.force_compact().await;
    let mut rx = agent.run("fifth turn".into());
    while let Some(event) = rx.recv().await {
        if matches!(
            event,
            AgentEvent::Provider(ProviderEvent::MessageEnd { .. })
        ) {
            break;
        }
    }

    let requests = provider.captured.lock().unwrap();
    assert!(requests[4].system.contains("skill-c"));
    assert!(!requests[4].system.contains("skill-b"));
}

#[test]
fn test_apply_persona_template_renders() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    agent.supports_vision = true;

    let persona = mew_personas::Persona {
        name: "templated".into(),
        description: "uses template vars".into(),
        body: "You are {{ persona_name }}. {% if supports_vision %}You can see images.{% else %}No vision.{% endif %}".into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: None,
            tools: None,
            tools_deny: None,
            skills: None,
            template: Some(true),
            ..Default::default()
        },
    };
    agent.apply_persona(&persona);
    let prompt = agent.persona_prompt.expect("prompt should be set");
    assert!(prompt.contains("You are templated."));
    assert!(prompt.contains("You can see images."));
    assert!(!prompt.contains("supports_vision"));
    assert!(!prompt.contains("{%"));
}

#[test]
fn test_apply_persona_without_template_is_verbatim() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    let persona = mew_personas::Persona {
        name: "plain".into(),
        description: "".into(),
        body: "Hello {{ name }}".into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: None,
            tools: None,
            tools_deny: None,
            skills: None,
            template: None, // verbatim — no rendering
            ..Default::default()
        },
    };
    agent.apply_persona(&persona);
    let prompt = agent.persona_prompt.expect("prompt should be set");
    // Template syntax is preserved literally when template is not enabled.
    assert_eq!(prompt, "Hello {{ name }}");
}

#[test]
fn test_apply_persona_template_sees_skill_descriptions() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    agent.set_skills(vec![mew_skills::Skill {
        name: "release-checklist".into(),
        description: "ships safely".into(),
        body: String::new(),
        path: std::path::PathBuf::new(),
        template: false,
    }]);
    let persona = mew_personas::Persona {
        name: "templated".into(),
        description: "lists skills".into(),
        body: "{% for s in available_skills %}{{ s.name }}: {{ s.description }} {% endfor %}"
            .into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: None,
            tools: None,
            tools_deny: None,
            skills: None,
            template: Some(true),
            ..Default::default()
        },
    };
    agent.apply_persona(&persona);
    let prompt = agent.persona_prompt.expect("prompt should be set");
    assert!(
        prompt.contains("release-checklist: ships safely"),
        "templated persona must see skill name and description, got: {prompt}"
    );
}

#[test]
fn test_set_skills_refreshes_template_ctx() {
    let agent = Agent::new(
        std::sync::Arc::new(FakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let mut agent = agent;
    agent.set_skills(vec![mew_skills::Skill {
        name: "skill-a".into(),
        description: "first".into(),
        body: String::new(),
        path: std::path::PathBuf::new(),
        template: false,
    }]);
    let persona = mew_personas::Persona {
        name: "templated".into(),
        description: "".into(),
        body: "static".into(),
        path: std::path::PathBuf::new(),
        config: mew_personas::PersonaConfig {
            model: None,
            tools: None,
            tools_deny: None,
            skills: None,
            template: Some(true),
            ..Default::default()
        },
    };
    agent.apply_persona(&persona);
    agent.set_skills(vec![mew_skills::Skill {
        name: "skill-b".into(),
        description: "second".into(),
        body: String::new(),
        path: std::path::PathBuf::new(),
        template: false,
    }]);
    let ctx = agent
        .template_ctx
        .try_read()
        .expect("template ctx lock")
        .clone()
        .expect("templated persona stores a template ctx");
    assert!(
        ctx.available_skills
            .iter()
            .any(|s| s.name == "skill-b" && s.description == "second"),
        "set_skills must refresh the shared template ctx, got: {:?}",
        ctx.available_skills
    );
    assert!(!ctx.available_skills.iter().any(|s| s.name == "skill-a"));
}

// --------------------------------------------------------------------------
// Reasoning truncation integration
// --------------------------------------------------------------------------
//
// These exercise the full agent.run() pipeline with a fake provider that
// emits a long ReasoningPart. They assert:
//   - the assistant message's reasoning text is truncated in self.messages
//   - a forged acknowledgement message is appended
//   - the next model request has tool_choice = Required
//   - threshold = 0 disables the behaviour entirely

/// Build a ProviderEvent script that emits one big ReasoningPart followed
/// by a single ToolCall and MessageEnd(ToolUse). Used to drive the
/// truncation path.
fn long_reasoning_then_tool_call_script(
    reasoning_chars: usize,
) -> Vec<mew_provider::ProviderEvent> {
    use mew_message::{
        Part, PartBase, ReasoningPart, ToolCallPart, ToolState, ToolStatePending, ToolTime,
    };
    let part_id = ulid::Ulid::new();
    let message_id = ulid::Ulid::new();
    let session_id = ulid::Ulid::new();
    let reasoning_text = "x".repeat(reasoning_chars);

    let mut events = vec![mew_provider::ProviderEvent::PartStart {
        part: Part::Reasoning(ReasoningPart {
            base: PartBase {
                id: part_id,
                message_id,
                session_id,
            },
            text: reasoning_text,
            signature: None,
            encrypted_content: None,
            provider_item_id: None,
        }),
    }];
    events.push(mew_provider::ProviderEvent::PartEnd { part_id });

    // Then a tool call (so the turn has something to do after truncation).
    let tc_id = ulid::Ulid::new();
    let tc_msg_id = ulid::Ulid::new();
    let tc_sess_id = ulid::Ulid::new();
    let now = chrono::Utc::now().timestamp_millis();
    events.push(mew_provider::ProviderEvent::PartStart {
        part: Part::ToolCall(ToolCallPart {
            base: PartBase {
                id: tc_id,
                message_id: tc_msg_id,
                session_id: tc_sess_id,
            },
            tool_name: "echo".into(),
            call_id: "call_1".into(),
            state: ToolState::Pending(ToolStatePending {
                input: serde_json::json!({"input": "hi"}),
                time: ToolTime {
                    start: now,
                    end: None,
                },
            }),
            raw_input: String::new(),
        }),
    });
    events.push(mew_provider::ProviderEvent::PartEnd { part_id: tc_id });
    events.push(mew_provider::ProviderEvent::MessageEnd {
        finish: Finish::ToolUse,
        usage: Tokens::default(),
        cost: 0.0,
    });
    events
}

#[tokio::test]
async fn test_long_reasoning_truncates_and_forges_ack() {
    let script1 = long_reasoning_then_tool_call_script(20_000); // ~5k tokens at 4 chars/tok
    let script2 = FakeProvider::text_response("done");
    // CapturingProvider pops scripts in order — first turn gets the
    // long-reasoning + tool-call, second turn gets a plain text
    // response (so the agent's turn loop terminates).
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![script1, script2]));
    let mut agent = Agent::new(
        provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );
    agent.set_reasoning_truncation_threshold(1000); // ~1000-token cap

    let mut rx = agent.run("think a lot".into());

    // Drain: PermissionRequest (EchoTool is mutating) → send AllowOnce →
    // MessageEnd → loop continues for the post-tool turn → second
    // MessageEnd. We pull events until we see two MessageEnds.
    let mut message_ends = 0;
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::Provider(ProviderEvent::MessageEnd { .. }) = &ev {
            message_ends += 1;
            if message_ends >= 2 {
                break;
            }
        }
        if let AgentEvent::PermissionRequest { tx, .. } = ev {
            let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
        }
    }

    // The assistant message in self.messages must have truncated reasoning.
    // Capture the truncator flag BEFORE acquiring the messages lock — the
    // flag accessor borrows agent mutably while the lock guard borrows
    // immutably, and we'd hit a borrow-checker conflict otherwise.
    // The truncator's "force tool" flag has been consumed by the second
    // turn already (that's the point — it set tool_choice on the next
    // request). Verify via the captured requests: the second request
    // should have tool_choice = Some(Required).
    // Scope the sync lock so it's released before the async `agent.messages`
    // lock below (clippy: await-holding-lock). The assert borrows `captured`
    // only inside this block.
    {
        let captured = provider.captured.lock().unwrap();
        assert!(
            captured.len() >= 2,
            "agent should have made at least 2 model requests, got {}",
            captured.len()
        );
        let second_req = &captured[1];
        let tc = second_req
            .params
            .as_ref()
            .and_then(|p| p.tool_choice)
            .expect("second request must have tool_choice set (the truncator's force flag)");
        assert!(
            matches!(tc, mew_provider::ToolChoice::Required),
            "second request tool_choice must be Required, got {:?}",
            tc
        );
    }

    let msgs = agent.messages.lock().await;
    let assistant = msgs
        .iter()
        .find(|m| {
            m.role == Role::Assistant && m.parts.iter().any(|p| matches!(p, Part::Reasoning(_)))
        })
        .expect("assistant message with reasoning should exist");
    let reasoning_text = assistant
        .parts
        .iter()
        .find_map(|p| match p {
            Part::Reasoning(rp) => Some(rp.text.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        reasoning_text.contains("truncated at ~1000 tokens"),
        "reasoning should be truncated with marker: len={}, head={:?}",
        reasoning_text.len(),
        &reasoning_text[..80.min(reasoning_text.len())]
    );
    assert!(
        reasoning_text.len() < 20_000,
        "truncated reasoning should be smaller than the original 20k chars, got {}",
        reasoning_text.len()
    );

    // The forged acknowledgement message must be present in history.
    let has_ack = msgs.iter().any(|m| {
        m.role == Role::Assistant
            && m.parts.iter().any(
                |p| matches!(p, Part::Text(tp) if tp.text.contains("Acknowledging overthinking")),
            )
    });
    assert!(
        has_ack,
        "forged acknowledgement assistant message must be in history"
    );

    // Regression: the ack must be appended as a Part on the same assistant
    // message (not as a new assistant message), so the wire builder keeps
    // pairing the original tool_calls with the next user message's
    // ToolResultParts. Forging a separate assistant message used to break
    // the alternation and cause providers to reject the request
    // ("insufficient tool messages following toolcalls").
    drop(msgs);
    let msgs = agent.messages.lock().await;
    let assistant_with_tool_call = msgs
        .iter()
        .find(|m| {
            m.role == Role::Assistant
                && m.parts.iter().any(|p| matches!(p, Part::ToolCall(_)))
                && m.parts.iter().any(|p| matches!(p, Part::Reasoning(_)))
        })
        .expect("assistant message should contain both tool_call and reasoning parts");
    assert!(
        assistant_with_tool_call
            .parts
            .iter()
            .any(|p| matches!(p, Part::Text(tp) if tp.text.contains("Acknowledging overthinking"))),
        "ack Text part must live on the SAME assistant message as the tool_call"
    );
}

#[tokio::test]
async fn test_short_reasoning_does_not_trigger_truncation() {
    // ~200 tokens — well under the default 5k threshold.
    let script1 = long_reasoning_then_tool_call_script(800);
    let script2 = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script1, script2]));
    let mut agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );
    // Default threshold (5000). Don't change it.

    let mut rx = agent.run("hi".into());
    let mut message_ends = 0;
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::Provider(ProviderEvent::MessageEnd { .. }) = &ev {
            message_ends += 1;
            if message_ends >= 2 {
                break;
            }
        }
        if let AgentEvent::PermissionRequest { tx, .. } = ev {
            let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
        }
    }

    let force_tool_flag = agent.take_force_tool_choice();

    // Reasoning must be intact (not truncated).
    let msgs = agent.messages.lock().await;
    let reasoning_text = msgs
        .iter()
        .flat_map(|m| m.parts.iter())
        .find_map(|p| match p {
            Part::Reasoning(rp) => Some(rp.text.clone()),
            _ => None,
        })
        .expect("reasoning part should exist");
    assert!(
        !reasoning_text.contains("truncated at ~"),
        "short reasoning must not be truncated, got len={}",
        reasoning_text.len()
    );
    assert_eq!(reasoning_text.len(), 800);

    // No acknowledgement was forged.
    let has_ack = msgs.iter().any(|m| {
        m.role == Role::Assistant
            && m.parts.iter().any(
                |p| matches!(p, Part::Text(tp) if tp.text.contains("Acknowledging overthinking")),
            )
    });
    assert!(
        !has_ack,
        "no acknowledgement should be forged for short reasoning"
    );

    // No force-tool flag.
    assert!(!force_tool_flag);
}

#[tokio::test]
async fn test_truncation_disabled_when_threshold_zero() {
    // Long reasoning but threshold = 0 disables truncation.
    let script1 = long_reasoning_then_tool_call_script(20_000);
    let script2 = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script1, script2]));
    let mut agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );
    agent.set_reasoning_truncation_threshold(0);

    let mut rx = agent.run("hi".into());
    let mut message_ends = 0;
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::Provider(ProviderEvent::MessageEnd { .. }) = &ev {
            message_ends += 1;
            if message_ends >= 2 {
                break;
            }
        }
        if let AgentEvent::PermissionRequest { tx, .. } = ev {
            let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
        }
    }

    let force_tool_flag = agent.take_force_tool_choice();
    let msgs = agent.messages.lock().await;
    let reasoning_text = msgs
        .iter()
        .flat_map(|m| m.parts.iter())
        .find_map(|p| match p {
            Part::Reasoning(rp) => Some(rp.text.clone()),
            _ => None,
        })
        .expect("reasoning should exist");
    assert_eq!(
        reasoning_text.len(),
        20_000,
        "threshold=0 disables truncation; reasoning must be intact"
    );
    assert!(!force_tool_flag);
}

#[tokio::test]
async fn test_set_reasoning_truncation_disabled_master_switch() {
    // Master switch off overrides a high threshold.
    let script1 = long_reasoning_then_tool_call_script(20_000);
    let script2 = FakeProvider::text_response("done");
    let provider = std::sync::Arc::new(StatefulFakeProvider::new(vec![script1, script2]));
    let mut agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![std::sync::Arc::new(EchoTool::mutating())],
        None,
    );
    agent.set_reasoning_truncation_threshold(100);
    agent.set_reasoning_truncation_enabled(false);

    let mut rx = agent.run("hi".into());
    let mut message_ends = 0;
    while let Some(ev) = rx.recv().await {
        if let AgentEvent::Provider(ProviderEvent::MessageEnd { .. }) = &ev {
            message_ends += 1;
            if message_ends >= 2 {
                break;
            }
        }
        if let AgentEvent::PermissionRequest { tx, .. } = ev {
            let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
        }
    }

    let msgs = agent.messages.lock().await;
    let reasoning_text = msgs
        .iter()
        .flat_map(|m| m.parts.iter())
        .find_map(|p| match p {
            Part::Reasoning(rp) => Some(rp.text.clone()),
            _ => None,
        })
        .expect("reasoning should exist");
    assert_eq!(
        reasoning_text.len(),
        20_000,
        "master switch off must skip truncation"
    );
}

// --------------------------------------------------------------------------
// Default `max_output_tokens` integration
// --------------------------------------------------------------------------
//
// These exercise the agent's default-max-output wiring: the catalog
// provides a value (capped at 32K), the turn loop injects it into the
// request unless the dispatcher/plugin overrides, and a user-set
// `set_default_max_output_tokens` overrides everything.

#[tokio::test]
async fn test_set_default_max_output_tokens_basic_setter() {
    let mut agent = Agent::new(
        std::sync::Arc::new(StatefulFakeProvider::new(vec![
            FakeProvider::text_response("ok"),
        ])),
        std::sync::Arc::new(NopDispatcher),
        None,
        Vec::new(),
        None,
    );
    assert_eq!(agent.default_max_output_tokens, 0);
    agent.set_default_max_output_tokens(8192);
    assert_eq!(agent.default_max_output_tokens, 8192);
}

#[tokio::test]
async fn test_set_default_max_output_tokens_clamps_negative_to_zero() {
    let mut agent = Agent::new(
        std::sync::Arc::new(StatefulFakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        Vec::new(),
        None,
    );
    agent.set_default_max_output_tokens(-1);
    assert_eq!(
        agent.default_max_output_tokens, 0,
        "negative must clamp to 0"
    );

    agent.set_default_max_output_tokens(-1_000_000);
    assert_eq!(agent.default_max_output_tokens, 0);
}

#[tokio::test]
async fn test_set_default_max_output_tokens_saturates_huge_via_field() {
    // The setter itself doesn't saturate (we want to keep the full
    // value for diagnostics / future fields); saturation happens at
    // the turn.rs call site. Verify the field holds the full i64 value.
    let mut agent = Agent::new(
        std::sync::Arc::new(StatefulFakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        Vec::new(),
        None,
    );
    agent.set_default_max_output_tokens(i64::MAX);
    assert_eq!(agent.default_max_output_tokens, i64::MAX);
}

#[tokio::test]
async fn test_set_default_max_output_tokens_zero_disables_override() {
    // Setter 0 → request's max_tokens is None (no override).
    let script = FakeProvider::text_response("ok");
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![script]));
    let mut agent = Agent::new(
        provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        None,
        Vec::new(),
        None,
    );
    agent.set_default_max_output_tokens(0);

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert!(
        captured[0]
            .params
            .as_ref()
            .and_then(|p| p.max_tokens)
            .is_none(),
        "setter(0) must disable override — request.max_tokens should be None"
    );
}

#[tokio::test]
async fn test_turn_loop_injects_default_max_output_into_request() {
    let script = FakeProvider::text_response("ok");
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![script]));
    let mut agent = Agent::new(
        provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        None,
        Vec::new(),
        None,
    );
    agent.set_default_max_output_tokens(16384);

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    let max = captured[0]
        .params
        .as_ref()
        .and_then(|p| p.max_tokens)
        .expect("default must be injected when dispatcher returns None");
    assert_eq!(max, 16384, "agent's default must reach the request");
}

#[tokio::test]
async fn test_user_dispatcher_max_tokens_wins_over_default() {
    // Build a dispatcher that overrides max_tokens. The agent's default
    // must NOT win. We construct a wrapper that holds a NopDispatcher
    // and overrides on_chat_params / on_chat_headers; the rest of the
    // 23 trait methods are pass-throughs.
    use mew_hooks::ChatParams;

    struct OverrideDispatcher {
        inner: NopDispatcher,
    }

    async fn pass_through(d: &OverrideDispatcher) {
        // Suppress the unused field warning on `inner` for these tests
        // — we use it for the field access in every method.
        let _ = &d.inner;
    }
    let _ = pass_through; // function exists only to suppress lint

    #[async_trait::async_trait]
    impl mew_hooks::Dispatcher for OverrideDispatcher {
        async fn on_chat_params(&self, _params: ChatParams) -> ChatParams {
            ChatParams {
                temperature: None,
                top_p: None,
                max_tokens: Some(1234),
                tool_choice: None,
            }
        }
        async fn on_chat_headers(&self, headers: http::HeaderMap) -> http::HeaderMap {
            headers
        }
        async fn init(&self, _: &mew_hooks::PluginHost) {}
        async fn shutdown(&self) {}
        async fn on_register_tools(&self) -> Vec<mew_hooks::ToolRegistration> {
            self.inner.on_register_tools().await
        }
        async fn on_register_slash_commands(&self) -> Vec<mew_hooks::SlashCommandDef> {
            self.inner.on_register_slash_commands().await
        }
        async fn execute_slash_command(&self, c: &str, a: &str) -> Option<String> {
            self.inner.execute_slash_command(c, a).await
        }
        async fn on_provider_event(&self, ev: &mew_provider::ProviderEvent) {
            self.inner.on_provider_event(ev).await
        }
        async fn on_tool_error(&self, c: &mew_hooks::ToolCall, e: &str) {
            self.inner.on_tool_error(c, e).await
        }
        async fn on_subagent_start(&self, n: &str, p: &str, d: Option<&str>) {
            self.inner.on_subagent_start(n, p, d).await
        }
        async fn on_subagent_end(&self, n: &str, p: &str, o: &str) {
            self.inner.on_subagent_end(n, p, o).await
        }
        async fn on_turn_end(&self, m: &[mew_message::Message]) {
            self.inner.on_turn_end(m).await
        }
        async fn on_pre_model_turn(&self, m: &[mew_message::Message], s: &str) {
            self.inner.on_pre_model_turn(m, s).await
        }
        async fn on_stop(&self) {
            self.inner.on_stop().await
        }
        async fn on_pre_compaction(&self, m: &[mew_message::Message]) {
            self.inner.on_pre_compaction(m).await
        }
        async fn on_post_compaction(&self, m: &[mew_message::Message]) {
            self.inner.on_post_compaction(m).await
        }
        async fn on_chat_message(&self, msg: mew_message::Message) -> mew_message::Message {
            self.inner.on_chat_message(msg).await
        }
        async fn on_system_prompt(&self, p: String) -> String {
            self.inner.on_system_prompt(p).await
        }
        async fn on_tool_execute_before(
            &self,
            c: &mew_hooks::ToolCall,
            v: serde_json::Value,
        ) -> mew_hooks::HookOutcome<serde_json::Value> {
            self.inner.on_tool_execute_before(c, v).await
        }
        async fn on_tool_execute_after(
            &self,
            c: &mew_hooks::ToolCall,
            o: mew_hooks::ToolOutput,
        ) -> mew_hooks::ToolOutput {
            self.inner.on_tool_execute_after(c, o).await
        }
        async fn on_permission_ask(
            &self,
            c: &mew_hooks::ToolCall,
            d: mew_hooks::PermissionDecision,
        ) -> mew_hooks::HookOutcome<mew_hooks::PermissionDecision> {
            self.inner.on_permission_ask(c, d).await
        }
        async fn on_shell_env(
            &self,
            e: std::collections::HashMap<String, String>,
        ) -> std::collections::HashMap<String, String> {
            self.inner.on_shell_env(e).await
        }
        async fn on_user_input(&self, p: String) -> String {
            self.inner.on_user_input(p).await
        }
        async fn on_persona_change(&self, o: Option<&str>, n: &str) {
            self.inner.on_persona_change(o, n).await
        }
        async fn on_session_save(&self) {
            self.inner.on_session_save().await
        }
        async fn on_model_finish(&self, f: &str, i: u32, o: u32, c: f64) {
            self.inner.on_model_finish(f, i, o, c).await
        }
    }

    let script = FakeProvider::text_response("ok");
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![script]));
    let dispatcher = std::sync::Arc::new(OverrideDispatcher {
        inner: NopDispatcher,
    });
    let mut agent = Agent::new(provider.clone(), dispatcher, None, Vec::new(), None);
    agent.set_default_max_output_tokens(16384);

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    let max = captured[0]
        .params
        .as_ref()
        .and_then(|p| p.max_tokens)
        .expect("dispatcher must have set max_tokens");
    assert_eq!(
        max, 1234,
        "dispatcher's explicit max_tokens must win over agent default"
    );
}

#[tokio::test]
async fn test_dispatcher_some_zero_is_honored_at_request_level() {
    // Some(0) is a valid request-level override. The Anthropic
    // adapter's wire floor is its problem (see Anthropic tests); the
    // agent itself must NOT silently convert Some(0) → None.
    use mew_hooks::ChatParams;

    struct ZeroDispatcher {
        inner: NopDispatcher,
    }

    #[async_trait::async_trait]
    impl mew_hooks::Dispatcher for ZeroDispatcher {
        async fn on_chat_params(&self, _: ChatParams) -> ChatParams {
            ChatParams {
                temperature: None,
                top_p: None,
                max_tokens: Some(0),
                tool_choice: None,
            }
        }
        async fn on_chat_headers(&self, h: http::HeaderMap) -> http::HeaderMap {
            h
        }
        async fn init(&self, _: &mew_hooks::PluginHost) {}
        async fn shutdown(&self) {}
        async fn on_register_tools(&self) -> Vec<mew_hooks::ToolRegistration> {
            self.inner.on_register_tools().await
        }
        async fn on_register_slash_commands(&self) -> Vec<mew_hooks::SlashCommandDef> {
            self.inner.on_register_slash_commands().await
        }
        async fn execute_slash_command(&self, c: &str, a: &str) -> Option<String> {
            self.inner.execute_slash_command(c, a).await
        }
        async fn on_provider_event(&self, ev: &mew_provider::ProviderEvent) {
            self.inner.on_provider_event(ev).await
        }
        async fn on_tool_error(&self, c: &mew_hooks::ToolCall, e: &str) {
            self.inner.on_tool_error(c, e).await
        }
        async fn on_subagent_start(&self, n: &str, p: &str, d: Option<&str>) {
            self.inner.on_subagent_start(n, p, d).await
        }
        async fn on_subagent_end(&self, n: &str, p: &str, o: &str) {
            self.inner.on_subagent_end(n, p, o).await
        }
        async fn on_turn_end(&self, m: &[mew_message::Message]) {
            self.inner.on_turn_end(m).await
        }
        async fn on_pre_model_turn(&self, m: &[mew_message::Message], s: &str) {
            self.inner.on_pre_model_turn(m, s).await
        }
        async fn on_stop(&self) {
            self.inner.on_stop().await
        }
        async fn on_pre_compaction(&self, m: &[mew_message::Message]) {
            self.inner.on_pre_compaction(m).await
        }
        async fn on_post_compaction(&self, m: &[mew_message::Message]) {
            self.inner.on_post_compaction(m).await
        }
        async fn on_chat_message(&self, msg: mew_message::Message) -> mew_message::Message {
            self.inner.on_chat_message(msg).await
        }
        async fn on_system_prompt(&self, p: String) -> String {
            self.inner.on_system_prompt(p).await
        }
        async fn on_tool_execute_before(
            &self,
            c: &mew_hooks::ToolCall,
            v: serde_json::Value,
        ) -> mew_hooks::HookOutcome<serde_json::Value> {
            self.inner.on_tool_execute_before(c, v).await
        }
        async fn on_tool_execute_after(
            &self,
            c: &mew_hooks::ToolCall,
            o: mew_hooks::ToolOutput,
        ) -> mew_hooks::ToolOutput {
            self.inner.on_tool_execute_after(c, o).await
        }
        async fn on_permission_ask(
            &self,
            c: &mew_hooks::ToolCall,
            d: mew_hooks::PermissionDecision,
        ) -> mew_hooks::HookOutcome<mew_hooks::PermissionDecision> {
            self.inner.on_permission_ask(c, d).await
        }
        async fn on_shell_env(
            &self,
            e: std::collections::HashMap<String, String>,
        ) -> std::collections::HashMap<String, String> {
            self.inner.on_shell_env(e).await
        }
        async fn on_user_input(&self, p: String) -> String {
            self.inner.on_user_input(p).await
        }
        async fn on_persona_change(&self, o: Option<&str>, n: &str) {
            self.inner.on_persona_change(o, n).await
        }
        async fn on_session_save(&self) {
            self.inner.on_session_save().await
        }
        async fn on_model_finish(&self, f: &str, i: u32, o: u32, c: f64) {
            self.inner.on_model_finish(f, i, o, c).await
        }
    }

    let script = FakeProvider::text_response("ok");
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![script]));
    let dispatcher = std::sync::Arc::new(ZeroDispatcher {
        inner: NopDispatcher,
    });
    let mut agent = Agent::new(provider.clone(), dispatcher, None, Vec::new(), None);
    agent.set_default_max_output_tokens(16384); // would normally win

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    let max = captured[0]
        .params
        .as_ref()
        .and_then(|p| p.max_tokens)
        .expect("dispatcher's Some(0) must reach the request");
    assert_eq!(
        max, 0,
        "Some(0) must be honored verbatim, not converted to None"
    );
}

#[tokio::test]
async fn test_default_max_output_saturates_to_i32_in_request() {
    // Setter stores i64, turn.rs clamps to i32. Verify a value > i32::MAX
    // saturates rather than panics or overflows.
    let script = FakeProvider::text_response("ok");
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![script]));
    let mut agent = Agent::new(
        provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        None,
        Vec::new(),
        None,
    );
    agent.set_default_max_output_tokens(i64::MAX);

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    let max = captured[0]
        .params
        .as_ref()
        .and_then(|p| p.max_tokens)
        .expect("huge default must be injected (saturated)");
    assert_eq!(
        max,
        i32::MAX,
        "huge default must saturate to i32::MAX in the request"
    );
}

#[tokio::test]
async fn test_default_max_output_caps_at_32k_logic_directly() {
    // This is a tiny unit-style test: the 32K cap is the
    // build_session_agent logic (`raw_max_output.min(32_768)`), not a
    // field invariant. The agent's setter doesn't apply the cap (it
    // stores whatever the user passed). Verify both halves of the
    // contract via a helper function we don't have to call through
    // build_session_agent here.
    let mut agent = Agent::new(
        std::sync::Arc::new(StatefulFakeProvider::new(vec![])),
        std::sync::Arc::new(NopDispatcher),
        None,
        Vec::new(),
        None,
    );
    // Simulate the cap that build_session_agent would apply to a
    // catalog value of 128K.
    let raw: i64 = 128_000;
    let capped = raw.min(32_768);
    agent.set_default_max_output_tokens(capped);
    assert_eq!(agent.default_max_output_tokens, 32_768);
}

// --------------------------------------------------------------------------
// Fallback models
// --------------------------------------------------------------------------
//
// When the primary provider returns a stream error and the active persona
// has `fallback_models` configured, the turn loop tries each fallback in
// order. The first that succeeds is used for the rest of the turn.

/// A provider that always returns an error on `stream`.
struct ErroringProvider;

#[tokio::test]
async fn fallback_code_mode_respects_persona_python_denial() {
    let fallback = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "done",
    )]));
    let mut agent = Agent::new(
        Arc::new(ErroringProvider),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.code_mode.mode = Some(mew_config::CodeMode::Full);
    agent.denied_tool_names.insert("python".into());
    agent.fallback_models = Some(vec!["test/fallback".into()]);
    let provider = fallback.clone();
    agent.set_provider_builder(Box::new(move |_| Ok(provider.clone())));
    let mut events = agent.run("run".into());
    while events.recv().await.is_some() {}
    let requests = fallback.captured.lock().unwrap();
    assert!(requests[0].tools.is_empty());
    assert!(!requests[0]
        .system
        .contains("The only direct tool is `python`"));
}

#[tokio::test]
async fn fallback_provider_respects_replay_budget_before_streaming() {
    let fallback = Arc::new(ReplayBudgetProvider {
        captured: StdMutex::new(vec![]),
        max_bytes: 100,
    });
    let mut agent = Agent::new(
        Arc::new(ErroringProvider),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.fallback_models = Some(vec!["test/fallback".into()]);
    let provider = fallback.clone();
    agent.set_provider_builder(Box::new(move |_| Ok(provider.clone())));
    let mut events = agent.run("x".repeat(500));
    let mut error = None;
    while let Some(event) = events.recv().await {
        if let AgentEvent::Error(message) = event {
            error = Some(message);
        }
    }
    assert!(
        error
            .as_deref()
            .is_some_and(|message| message.contains("replay limit")),
        "expected replay limit error, got {error:?}"
    );
    assert!(fallback.captured.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fallback_uses_its_own_code_mode_for_requests_and_execution() {
    for fallback_mode in [mew_config::CodeMode::Full, mew_config::CodeMode::Off] {
        let call = if fallback_mode == mew_config::CodeMode::Full {
            FakeProvider::tool_call(
                "python",
                "fallback-call",
                serde_json::json!({"source":"text('from python')"}),
            )
        } else {
            FakeProvider::tool_call(
                "echo",
                "fallback-call",
                serde_json::json!({"input":"from echo"}),
            )
        };
        let fallback = Arc::new(CapturingProvider::new(vec![
            call,
            FakeProvider::text_response("done"),
        ]));
        let mut agent = Agent::new(
            Arc::new(ErroringProvider),
            Arc::new(NopDispatcher),
            None,
            vec![Arc::new(mew_tools::tools::echo::Echo)],
            None,
        );
        agent.set_model_info("primary", "test");
        agent.code_mode.mode = Some(if fallback_mode == mew_config::CodeMode::Full {
            mew_config::CodeMode::Off
        } else {
            mew_config::CodeMode::Full
        });
        agent.code_mode.isolated = false;
        agent
            .code_mode
            .models
            .insert("test/fallback".into(), fallback_mode);
        agent.fallback_models = Some(vec!["test/fallback".into()]);
        let provider = fallback.clone();
        agent.set_provider_builder(Box::new(move |_| Ok(provider.clone())));
        let mut events = agent.run("run".into());
        while let Some(event) = events.recv().await {
            if let AgentEvent::PermissionRequest { tx, .. } = event {
                tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
            }
        }
        {
            let requests = fallback.captured.lock().unwrap();
            let names: Vec<_> = requests[0]
                .tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect();
            assert_eq!(
                names,
                if fallback_mode == mew_config::CodeMode::Full {
                    vec!["python"]
                } else {
                    vec!["echo"]
                }
            );
            assert_eq!(
                requests[0]
                    .system
                    .contains("tools.read({\"path\": \"file.txt\"})"),
                fallback_mode == mew_config::CodeMode::Full
            );
        }
        let messages = agent.messages.lock().await;
        assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part, Part::ToolCall(call) if call.call_id == "fallback-call" && matches!(&call.state, ToolState::Completed(_)))));
    }
}

#[tokio::test]
async fn fallback_uses_codex_catalog_recommendation() {
    let fallback = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call(
            "python",
            "fallback-call",
            serde_json::json!({"source":"text('from python')"}),
        ),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        Arc::new(ErroringProvider),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.set_model_info("primary", "test");
    agent.codex_code_mode_models =
        Arc::new(std::collections::HashSet::from(["gpt-6-luna".to_string()]));
    agent.code_mode.isolated = false;
    agent.fallback_models = Some(vec!["codex/gpt-6-luna".into()]);
    let provider = fallback.clone();
    agent.set_provider_builder(Box::new(move |_| Ok(provider.clone())));
    let mut events = agent.run("run".into());
    while let Some(event) = events.recv().await {
        if let AgentEvent::PermissionRequest { tx, .. } = event {
            tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
        }
    }
    assert_eq!(fallback.captured.lock().unwrap()[0].tools[0].name, "python");
    let messages = agent.messages.lock().await;
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part, Part::ToolCall(call) if call.call_id == "fallback-call" && call.state.output() == Some("from python\n"))));
}

#[async_trait::async_trait]
impl Provider for ErroringProvider {
    fn name(&self) -> &str {
        "erroring"
    }
    async fn stream(&self, _req: Request) -> Result<EventStream, ProviderError> {
        Err(ProviderError::Message("primary provider down".into()))
    }
}

#[tokio::test]
async fn cancellation_interrupts_primary_and_fallback_provider_startup() {
    #[derive(Default)]
    struct WaitingProvider(tokio::sync::Notify);

    #[async_trait]
    impl Provider for WaitingProvider {
        fn name(&self) -> &str {
            "waiting"
        }

        async fn stream(&self, _req: Request) -> Result<EventStream, ProviderError> {
            self.0.notify_one();
            std::future::pending().await
        }
    }

    for fallback in [false, true] {
        let waiting = Arc::new(WaitingProvider::default());
        let provider: Arc<dyn Provider> = if fallback {
            Arc::new(ErroringProvider)
        } else {
            waiting.clone()
        };
        let mut agent = Agent::new(provider, Arc::new(NopDispatcher), None, vec![], None);
        if fallback {
            let fallback_provider = waiting.clone();
            agent.fallback_models = Some(vec!["test/waiting".into()]);
            agent.set_provider_builder(Box::new(move |_| Ok(fallback_provider.clone())));
        }

        let cancel = tokio_util::sync::CancellationToken::new();
        let mut events = agent.run_with_parts("hello".into(), vec![], Some(cancel.clone()));
        tokio::time::timeout(std::time::Duration::from_secs(3), waiting.0.notified())
            .await
            .expect("provider startup did not begin");
        cancel.cancel();
        let errors = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let mut errors = Vec::new();
            while let Some(event) = events.recv().await {
                if let AgentEvent::Error(error) = event {
                    errors.push(error);
                }
            }
            errors
        })
        .await
        .expect("cancelled provider startup did not finish");
        assert_eq!(errors, ["aborted"]);
    }
}

#[tokio::test]
async fn test_fallback_model_retries_on_stream_error() {
    use mew_message::SessionId;

    // Primary provider always errors; the fallback succeeds with a text
    // response.
    let fallback_provider = std::sync::Arc::new(FakeProvider::new(FakeProvider::text_response(
        "fallback response",
    )));
    let fallback_clone = fallback_provider.clone();

    let mut agent = Agent::new(
        std::sync::Arc::new(ErroringProvider),
        std::sync::Arc::new(NopDispatcher),
        None,
        Vec::new(),
        Some(SessionId::default()),
    );
    // Configure fallback models + the provider builder.
    agent.fallback_models = Some(vec!["z-ai/glm-4.5-air".to_string()]);
    agent.set_provider_builder(Box::new(move |_model_str: &str| {
        Ok(fallback_clone.clone() as std::sync::Arc<dyn Provider>)
    }));

    let mut rx = agent.run("hello".into());
    let mut got_text = String::new();
    let mut tried_fallback = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            crate::AgentEvent::Provider(ProviderEvent::PartDelta { delta, .. }) => {
                got_text.push_str(&delta);
            }
            AgentEvent::Provider(ProviderEvent::RetryWait { reason, .. })
                if reason.contains("trying fallback") =>
            {
                tried_fallback = true;
            }
            AgentEvent::Error(error) => {
                panic!("successful fallback emitted a terminal error: {error}")
            }
            _ => {}
        }
    }
    assert!(
        tried_fallback,
        "should have emitted a 'trying fallback' status"
    );
    assert!(
        got_text.contains("fallback response"),
        "should have received the fallback response, got: {got_text}"
    );
}

#[tokio::test]
async fn test_no_fallback_models_means_fatal_error() {
    use mew_message::SessionId;

    let agent = Agent::new(
        std::sync::Arc::new(ErroringProvider),
        std::sync::Arc::new(NopDispatcher),
        None,
        Vec::new(),
        Some(SessionId::default()),
    );
    // No fallback_models configured — the error should be fatal.
    let mut rx = agent.run("hello".into());
    let mut got_fatal = false;
    while let Some(ev) = rx.recv().await {
        if let crate::AgentEvent::Error(msg) = ev {
            if msg.contains("provider stream") {
                got_fatal = true;
            }
        }
    }
    assert!(
        got_fatal,
        "should have emitted a fatal 'provider stream' error"
    );
}

// ------------------------------------------------------------------
// Subagent batch-wait tests
// ------------------------------------------------------------------

fn subagent_with_real_runner(
    root: &std::path::Path,
    scripts: Vec<Vec<ProviderEvent>>,
    tools: Vec<Arc<dyn Tool>>,
    cwd: std::path::PathBuf,
    workspace_roots: Vec<std::path::PathBuf>,
) -> (Agent, Arc<CapturingProvider>) {
    let provider = Arc::new(CapturingProvider::new(scripts));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.subagent_defs = vec![mew_subagents::SubagentDef {
        name: "worker".into(),
        description: "worker".into(),
        model: None,
        tools: None,
        max_turns: Some(10),
        max_duration_secs: Some(60),
        body: String::new(),
        path: std::path::PathBuf::new(),
        template: false,
        can_spawn: false,
        output_schema: None,
    }];
    agent.subagent_runner = Some(Arc::new(
        crate::runner::SimpleRunner::new(provider.clone(), tools, Arc::new(NopDispatcher))
            .with_session_root(root.to_path_buf())
            .with_workspace(cwd, workspace_roots, None),
    ));
    (agent, provider)
}

#[tokio::test]
async fn collected_subagent_result_excludes_narration_but_preserves_child_history() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut progress = FakeProvider::text_response("checking the repository");
    progress.pop();
    progress.extend(FakeProvider::tool_call(
        "progress_update",
        "child-progress",
        serde_json::json!({"message": "checking"}),
    ));
    let (agent, _) = subagent_with_real_runner(
        tmp.path(),
        vec![progress, FakeProvider::text_response("the final result")],
        vec![Arc::new(mew_tools::tools::progress_update::ProgressUpdate)],
        tmp.path().to_path_buf(),
        vec![],
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let task = agent
        .start_subagent("worker", "inspect", None, None, &tx)
        .await
        .unwrap();
    let mut child_id = None;
    let mut streamed = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            match event {
                AgentEvent::SubagentStart {
                    child_session_id, ..
                } => child_id = Some(child_session_id),
                AgentEvent::SubagentProgress { child_event, .. } => {
                    if let AgentEvent::Provider(ProviderEvent::PartDelta {
                        field: "text",
                        delta,
                        ..
                    }) = *child_event
                    {
                        streamed.push_str(&delta);
                    }
                }
                AgentEvent::SubagentEnd { .. } => break,
                _ => {}
            }
        }
    })
    .await
    .expect("child did not finish");
    let (result, _) = agent.wait_subagent(&task).await.unwrap();
    assert!(
        matches!(result, mew_subagents::SubagentResult::Complete { text, .. } if text == "the final result")
    );
    assert_eq!(streamed, "checking the repositorythe final result");
    let child_root = tmp
        .path()
        .join(agent.session_id.to_string())
        .join("subagents");
    let history = mew_session::Reader::load_from(&child_root, &child_id.unwrap())
        .await
        .unwrap();
    let child_text: Vec<_> = history
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|part| match part {
            Part::Text(text) if !text.synthetic => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    assert!(child_text.contains(&"checking the repository"));
    assert!(child_text.contains(&"the final result"));
}

#[tokio::test]
async fn subagent_start_preserves_child_progress_text_and_tool_events() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (agent, _provider) = subagent_with_real_runner(
        tmp.path(),
        vec![
            FakeProvider::tool_call(
                "progress_update",
                "child-progress",
                serde_json::json!({"message":"checking session state"}),
            ),
            FakeProvider::text_response("child final answer"),
        ],
        vec![Arc::new(mew_tools::tools::progress_update::ProgressUpdate)],
        tmp.path().to_path_buf(),
        vec![],
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let task = agent
        .start_subagent("worker", "inspect", None, None, &tx)
        .await
        .unwrap();
    let mut status = None;
    let mut tool_started = false;
    let mut tool_completed = false;
    let mut text = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            match event {
                AgentEvent::SubagentStatus {
                    parent_call_id,
                    tool_name,
                    message,
                } => {
                    assert_eq!(parent_call_id, task);
                    assert_eq!(tool_name, "progress_update");
                    status = Some(message);
                }
                AgentEvent::SubagentProgress {
                    parent_call_id,
                    child_event,
                } => {
                    assert_eq!(parent_call_id, task);
                    match *child_event {
                        AgentEvent::ToolStart { call_id } => {
                            assert_eq!(call_id, "child-progress");
                            tool_started = true;
                        }
                        AgentEvent::ToolEnd { call_id, success } => {
                            assert_eq!(call_id, "child-progress");
                            tool_completed = success;
                        }
                        AgentEvent::Provider(ProviderEvent::PartDelta {
                            field: "text",
                            delta,
                            ..
                        }) => text.push_str(&delta),
                        _ => {}
                    }
                }
                AgentEvent::SubagentEnd { parent_call_id, .. } => {
                    assert_eq!(parent_call_id, task);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("child did not finish");
    assert_eq!(status.as_deref(), Some("checking session state"));
    assert!(tool_started && tool_completed);
    assert_eq!(text, "child final answer");
    assert!(
        matches!(agent.wait_subagent(&task).await.unwrap().0, mew_subagents::SubagentResult::Complete { text, .. } if text == "child final answer")
    );
}

#[tokio::test]
async fn subagent_question_reaches_parent_and_preserves_answer_in_child_history() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (agent, _) = subagent_with_real_runner(
        tmp.path(),
        vec![
            FakeProvider::tool_call(
                "ask_user_question",
                "child-question",
                serde_json::json!({
                    "questions": [{"prompt": "which file?", "options": [
                        {"label": "source", "description": "implementation file"},
                        {"label": "test", "description": "regression file"}
                    ]}]
                }),
            ),
            FakeProvider::text_response("finished"),
        ],
        vec![],
        tmp.path().to_path_buf(),
        vec![],
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let task = agent
        .start_subagent("worker", "ask before editing", None, None, &tx)
        .await
        .unwrap();
    let mut child_id = None;
    let mut asked = false;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            match event {
                AgentEvent::SubagentStart {
                    child_session_id, ..
                } => child_id = Some(child_session_id),
                AgentEvent::SubagentAskUser {
                    source,
                    call_id,
                    questions,
                    tx,
                } => {
                    assert_eq!(source.parent_call_id, task);
                    assert_eq!(source.child_session_id, *child_id.as_ref().unwrap());
                    assert_eq!(source.name, "worker");
                    assert!(source.display_name.is_some());
                    assert_eq!(call_id, "child-question");
                    assert_eq!(questions[0].options[1].description, "regression file");
                    assert_eq!(questions[0].prompt, "which file?");
                    asked = true;
                    tx.send(vec!["test".into()]).unwrap();
                }
                AgentEvent::SubagentEnd { parent_call_id, .. } => {
                    assert_eq!(parent_call_id, task);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(
        asked,
        "child question was dropped before reaching the parent"
    );
    let messages = mew_session::Reader::load_subagent_from(
        tmp.path(),
        &agent.session_id.to_string(),
        &child_id.unwrap(),
    )
    .await
    .unwrap();
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(
        part, mew_message::Part::ToolCall(call) if matches!(
            &call.state, mew_message::ToolState::Completed(state) if state.output.contains("A (selected): test")
        )
    )), "answer did not reach the real child tool");
}

#[tokio::test]
async fn subagent_start_permission_reply_controls_real_child_file_write() {
    for decision in [
        mew_hooks::PermissionDecision::AllowOnce,
        mew_hooks::PermissionDecision::Deny,
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let input = serde_json::json!({"path":"child.txt","content":"approved child output"});
        let (agent, _provider) = subagent_with_real_runner(
            tmp.path(),
            vec![
                FakeProvider::tool_call("write", "child-write", input.clone()),
                FakeProvider::text_response("finished"),
            ],
            vec![Arc::new(mew_tools::tools::write::Write)],
            tmp.path().to_path_buf(),
            vec![tmp.path().to_path_buf()],
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let task = agent
            .start_subagent("worker", "write the file", None, None, &tx)
            .await
            .unwrap();
        let mut prompted = false;
        let mut success = None;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(event) = rx.recv().await {
                match event {
                    AgentEvent::SubagentPermissionRequest {
                        parent_call_id,
                        call,
                        tx,
                    } => {
                        assert_eq!(parent_call_id, task);
                        assert_eq!(call.call_id, "child-write");
                        assert_eq!(call.tool_name, "write");
                        assert_eq!(call.input, input);
                        prompted = true;
                        tx.send(decision).unwrap();
                    }
                    AgentEvent::SubagentProgress { child_event, .. } => {
                        if let AgentEvent::ToolEnd {
                            call_id,
                            success: completed,
                        } = *child_event
                        {
                            assert_eq!(call_id, "child-write");
                            success = Some(completed);
                        }
                    }
                    AgentEvent::SubagentEnd { .. } => break,
                    _ => {}
                }
            }
        })
        .await
        .expect("permission reply did not reach the child");
        assert!(prompted, "child permission was silently dropped");
        let allowed = decision == mew_hooks::PermissionDecision::AllowOnce;
        assert_eq!(success, Some(allowed));
        if allowed {
            assert_eq!(
                tokio::fs::read_to_string(tmp.path().join("child.txt"))
                    .await
                    .unwrap(),
                "approved child output"
            );
        } else {
            assert!(!tmp.path().join("child.txt").exists());
        }
        agent.wait_subagent(&task).await.unwrap();
    }
}

#[tokio::test]
async fn subagent_start_workspace_reply_reaches_real_child_reader() {
    let tmp = tempfile::TempDir::new().unwrap();
    let workspace = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    tokio::fs::create_dir_all(&workspace).await.unwrap();
    tokio::fs::create_dir_all(&outside).await.unwrap();
    let path = outside.join("child.txt");
    tokio::fs::write(&path, "outside workspace sentinel")
        .await
        .unwrap();
    let (agent, provider) = subagent_with_real_runner(
        tmp.path(),
        vec![
            FakeProvider::tool_call("read", "child-read", serde_json::json!({"path":path})),
            FakeProvider::text_response("finished"),
        ],
        vec![Arc::new(mew_tools::tools::read::Read)],
        workspace.clone(),
        vec![workspace],
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let task = agent
        .start_subagent("worker", "read the file", None, None, &tx)
        .await
        .unwrap();
    let mut prompted = false;
    let mut child_id = None;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            match event {
                AgentEvent::WorkspacePermissionRequest { path, tx } => {
                    assert_eq!(path, outside);
                    prompted = true;
                    tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
                }
                AgentEvent::SubagentEnd {
                    child_session_id, ..
                } => {
                    child_id = Some(child_session_id);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("workspace reply did not reach the child");
    assert!(prompted, "child workspace permission was silently dropped");
    agent.wait_subagent(&task).await.unwrap();
    let messages = mew_session::Reader::load_subagent_from(
        tmp.path(),
        &agent.session_id.to_string(),
        &child_id.unwrap(),
    )
    .await
    .unwrap();
    assert!(messages
        .iter()
        .flat_map(|message| &message.parts)
        .any(|part| matches!(part, Part::ToolCall(call) if call.call_id == "child-read")));
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part, Part::ToolCall(call) if matches!(&call.state, ToolState::Completed(completed) if completed.output.contains("outside workspace sentinel")))));
    assert_eq!(
        messages.len(),
        4,
        "child revisions must not duplicate messages"
    );
    let requests = provider.captured.lock().unwrap();
    assert!(requests.last().unwrap().messages.iter().flat_map(|message| &message.parts).any(|part| matches!(part, Part::ToolCall(call) if matches!(&call.state, ToolState::Completed(completed) if completed.output.contains("outside workspace sentinel")))));
}

#[tokio::test]
async fn terminal_tool_states_survive_top_level_reload_without_duplicate_messages() {
    for decision in [
        mew_hooks::PermissionDecision::AllowOnce,
        mew_hooks::PermissionDecision::Deny,
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let session_id = mew_message::SessionId::new();
        let writer = mew_session::Writer::open_at(tmp.path(), &session_id.to_string())
            .await
            .unwrap();
        let input = serde_json::json!({"path":"output.txt","content":"persisted output"});
        let provider = Arc::new(StatefulFakeProvider::new(vec![
            FakeProvider::tool_call("write", "persisted-write", input),
            FakeProvider::text_response("finished"),
        ]));
        let mut agent = Agent::new(
            provider,
            Arc::new(NopDispatcher),
            Some(writer),
            vec![Arc::new(mew_tools::tools::write::Write)],
            Some(session_id),
        );
        agent.cwd = tmp.path().to_path_buf();
        agent.workspace_roots = vec![tmp.path().to_path_buf()];
        let mut rx = agent.run("write output".into());
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(event) = rx.recv().await {
                if let AgentEvent::PermissionRequest { tx, .. } = event {
                    tx.send(decision).unwrap();
                }
            }
        })
        .await
        .expect("tool did not finish");
        let expected = agent.messages.lock().await.clone();
        let history = mew_session::Reader::load_from(tmp.path(), &session_id.to_string())
            .await
            .unwrap();
        assert_eq!(
            history, expected,
            "completed/error tool input and output must survive reload"
        );
        assert_eq!(history.len(), 4);
        let resumed = Agent::new(
            Arc::new(FakeProvider::new(vec![])),
            Arc::new(NopDispatcher),
            None,
            vec![],
            Some(session_id),
        );
        resumed.load_messages(history).await;
        assert_eq!(*resumed.messages.lock().await, expected);
    }
}

#[tokio::test]
async fn subagent_exit_tool_records_its_final_output_before_reporting_completion() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (agent, provider) = subagent_with_real_runner(
        tmp.path(),
        vec![FakeProvider::tool_call(
            "exit_tool",
            "child-exit",
            serde_json::json!({"final_answer":"complete deliverable"}),
        )],
        vec![Arc::new(mew_tools::tools::exit_tool::ExitTool)],
        tmp.path().to_path_buf(),
        vec![],
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let task = agent
        .start_subagent("worker", "finish the task", None, None, &tx)
        .await
        .unwrap();
    let mut tool_completed = false;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            match event {
                AgentEvent::SubagentProgress { child_event, .. } => {
                    if let AgentEvent::ToolEnd { call_id, success } = *child_event {
                        assert_eq!(call_id, "child-exit");
                        tool_completed = success;
                    }
                }
                AgentEvent::SubagentEnd { child_session_id, .. } => {
                    let history = mew_session::Reader::load_subagent_from(tmp.path(), &agent.session_id.to_string(), &child_session_id).await.unwrap();
                    assert!(history.iter().flat_map(|message| &message.parts).any(|part| matches!(part, Part::ToolCall(call) if matches!(&call.state, ToolState::Completed(completed) if completed.output == "complete deliverable"))), "terminal child trace must contain the exit output");
                    assert_eq!(history.len(), 3, "completed exit must include its tool result");
                    break;
                }
                _ => {}
            }
        }
    }).await.expect("exit did not finish the child");
    assert!(
        tool_completed,
        "terminal child tool event must precede SubagentEnd"
    );
    let result = agent.wait_subagent(&task).await.unwrap().0;
    assert!(
        matches!(result, mew_subagents::SubagentResult::Complete { text, .. } if text == "complete deliverable")
    );
    assert_eq!(
        provider.captured.lock().unwrap().len(),
        1,
        "exit must prevent another provider request"
    );
}

/// A stub runner that fails on prompts containing "fail" and completes
/// otherwise. Reports Started so the task registry gets a child session id.
struct StubRunner;

#[async_trait]
impl mew_subagents::SubagentRunner for StubRunner {
    async fn run(
        &self,
        opts: mew_subagents::SubagentRunOptions<'_>,
    ) -> Result<mew_subagents::SubagentResult, mew_subagents::SubagentError> {
        let _ = opts
            .event_tx
            .send(mew_subagents::SubagentEvent::Started {
                child_session_id: "child-session".into(),
                display_name: None,
            })
            .await;
        if opts.prompt.contains("fail") {
            Ok(mew_subagents::SubagentResult::Error {
                reason: "boom".into(),
            })
        } else {
            Ok(mew_subagents::SubagentResult::Complete {
                text: format!("done: {}", opts.prompt),
                turns_used: 1,
                hit_turn_limit: false,
                hit_time_limit: false,
                session_unavailable: false,
                manifests: vec![],
            })
        }
    }
}

fn stub_agent_with_subagents(provider: Arc<dyn Provider>) -> Agent {
    let mut agent = Agent::new(
        provider,
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.subagent_defs = vec![mew_subagents::SubagentDef {
        name: "stub".into(),
        description: "stub subagent".into(),
        model: None,
        tools: None,
        max_turns: None,
        max_duration_secs: None,
        body: String::new(),
        path: std::path::PathBuf::new(),
        template: false,
        can_spawn: false,
        output_schema: None,
    }];
    agent.subagent_runner = Some(std::sync::Arc::new(StubRunner));
    agent
}

async fn start_stub(agent: &Agent, prompt: &str) -> String {
    start_stub_linked(agent, prompt, None).await
}

async fn start_stub_linked(agent: &Agent, prompt: &str, todo_id: Option<usize>) -> String {
    let (ev_tx, _ev_rx) = tokio::sync::mpsc::channel(16);
    agent
        .start_subagent("stub", prompt, None, todo_id, &ev_tx)
        .await
        .expect("start_subagent")
}

#[tokio::test]
async fn test_subagent_wait_batch_collects_results() {
    let agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    let id_a = start_stub(&agent, "task a").await;
    let id_b = start_stub(&agent, "task b").await;

    let out = agent
        .wait_subagents_batch(vec![id_a.clone(), id_b.clone()])
        .await;
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed[&id_a]["status"], "complete");
    assert_eq!(parsed[&id_a]["text"], "done: task a");
    assert_eq!(parsed[&id_b]["status"], "complete");
    assert_eq!(parsed[&id_b]["text"], "done: task b");

    // Collected tasks leave the registry.
    assert!(agent.subagent_task_ids().await.is_empty());
}

/// A stub runner that sleeps 150ms before completing, so batch-wait
/// concurrency can be measured.
struct SlowRunner;

#[async_trait]
impl mew_subagents::SubagentRunner for SlowRunner {
    async fn run(
        &self,
        opts: mew_subagents::SubagentRunOptions<'_>,
    ) -> Result<mew_subagents::SubagentResult, mew_subagents::SubagentError> {
        let _ = opts
            .event_tx
            .send(mew_subagents::SubagentEvent::Started {
                child_session_id: "child-session".into(),
                display_name: None,
            })
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        Ok(mew_subagents::SubagentResult::Complete {
            text: format!("done: {}", opts.prompt),
            turns_used: 1,
            hit_turn_limit: false,
            hit_time_limit: false,
            session_unavailable: false,
            manifests: vec![],
        })
    }
}

#[tokio::test]
async fn test_subagent_wait_batch_awaits_tasks_concurrently() {
    let mut agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    agent.subagent_runner = Some(std::sync::Arc::new(SlowRunner));

    let id_a = start_stub(&agent, "a").await;
    let id_b = start_stub(&agent, "b").await;

    let start = std::time::Instant::now();
    let out = agent.wait_subagents_batch(vec![id_a, id_b]).await;
    let elapsed = start.elapsed();

    // Two 150ms tasks: concurrent collection ~150ms, sequential ~300ms.
    assert!(
        elapsed < std::time::Duration::from_millis(250),
        "batch wait took {elapsed:?}; tasks were awaited sequentially"
    );
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed.as_object().map(|m| m.len()), Some(2));
}

#[tokio::test]
async fn test_subagent_wait_batch_isolates_failures() {
    let agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    let ok = start_stub(&agent, "fine").await;
    let bad = start_stub(&agent, "fail here").await;

    let out = agent
        .wait_subagents_batch(vec![ok.clone(), bad.clone()])
        .await;
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed[&ok]["status"], "complete");
    assert_eq!(parsed[&bad]["status"], "failed");
    assert!(parsed[&bad]["text"].as_str().unwrap().contains("boom"));
}

#[tokio::test]
async fn test_subagent_task_ids_lists_outstanding() {
    let agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    let id = start_stub(&agent, "x").await;
    let ids = agent.subagent_task_ids().await;
    assert_eq!(ids, vec![id.clone()]);

    // Draining via the batch path empties the outstanding set (the "all"
    // tool path collects exactly these ids).
    let out = agent.wait_subagents_batch(ids).await;
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed[&id]["status"], "complete");
    assert!(agent.subagent_task_ids().await.is_empty());
}

#[tokio::test]
async fn test_subagent_wait_batch_unknown_task_is_per_task_failure() {
    let agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    let out = agent
        .wait_subagents_batch(vec!["sa_nonexistent".to_string()])
        .await;
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["sa_nonexistent"]["status"], "failed");
}

#[tokio::test]
async fn test_subagent_concurrency_cap_rejects_overflow_and_frees_on_collect() {
    let mut agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    agent.max_concurrent_subagents = 2;

    let id_a = start_stub(&agent, "a").await;
    let _id_b = start_stub(&agent, "b").await;

    let err = {
        let (ev_tx, _rx) = tokio::sync::mpsc::channel(16);
        agent
            .start_subagent("stub", "c", None, None, &ev_tx)
            .await
            .expect_err("third spawn must hit the cap")
    };
    assert!(err.contains("concurrency cap"), "unexpected error: {err}");

    // Collecting a result frees a slot.
    agent.wait_subagent(&id_a).await.expect("collect a");
    let _id_c = start_stub(&agent, "c").await;
}

#[tokio::test]
async fn test_subagent_concurrency_cap_zero_is_unlimited() {
    let mut agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    agent.max_concurrent_subagents = 0;

    for i in 0..6 {
        start_stub(&agent, &format!("task {i}")).await;
    }
    assert_eq!(agent.subagent_task_ids().await.len(), 6);
}

// ------------------------------------------------------------------
// Leak-reminder tests
// ------------------------------------------------------------------

async fn agent_messages_contain(agent: &Agent, needle: &str) -> bool {
    let msgs = agent.messages.lock().await;
    msgs.iter().any(|m| {
        m.parts.iter().any(|p| match p {
            Part::Text(t) => t.text.contains(needle),
            _ => false,
        })
    })
}

#[tokio::test]
async fn test_leak_reminder_fires_for_uncollected_subagent_tasks() {
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response("first answer"),
        FakeProvider::text_response("collected now"),
    ]));
    let mut agent = stub_agent_with_subagents(provider.clone());
    agent.leak_reminder_max = 1;

    // Completed-but-uncollected tasks count as leaks.
    let _task = start_stub(&agent, "background work").await;

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    assert!(
        agent_messages_contain(&agent, "subagent_task_reminder").await,
        "expected a synthetic leak-reminder message in history"
    );
    // One request before the reminder, one after the loop-back.
    assert_eq!(provider.captured.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn test_leak_reminder_disabled_means_no_reminder() {
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "answer",
    )]));
    let mut agent = stub_agent_with_subagents(provider.clone());
    agent.leak_reminder = false;

    let _task = start_stub(&agent, "background work").await;

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    assert!(!agent_messages_contain(&agent, "subagent_task_reminder").await);
    assert_eq!(provider.captured.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn test_leak_reminder_not_fired_when_no_outstanding_tasks() {
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "answer",
    )]));
    let agent = stub_agent_with_subagents(provider.clone());

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    assert!(!agent_messages_contain(&agent, "subagent_task_reminder").await);
    assert_eq!(provider.captured.lock().unwrap().len(), 1);
}

// ------------------------------------------------------------------
// Todo-link tests
// ------------------------------------------------------------------

#[tokio::test]
async fn test_subagent_start_rejects_unknown_todo_link() {
    let agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    let (ev_tx, _rx) = tokio::sync::mpsc::channel(16);
    let err = agent
        .start_subagent("stub", "x", None, Some(99), &ev_tx)
        .await
        .expect_err("linking to a missing todo must fail");
    assert!(err.contains("no todo with id 99"), "unexpected: {err}");
}

#[tokio::test]
async fn test_collected_linked_task_suggests_todo_complete() {
    let agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    {
        let mut todos = agent.todos.lock().await;
        todos.create(vec![("do the thing".to_string(), vec![])]);
    }
    let id = start_stub_linked(&agent, "work", Some(1)).await;

    let (result, todo_id) = agent.wait_subagent(&id).await.expect("collect");
    assert_eq!(todo_id, Some(1));
    let (text, ok, _) = crate::agent::format_subagent_result(Ok((result, todo_id)));
    assert!(ok);
    assert!(
        text.contains("linked to todo #1"),
        "expected todo suggestion in output: {text}"
    );
}

#[tokio::test]
async fn test_leak_reminder_lists_linked_todo() {
    let provider = std::sync::Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response("first answer"),
        FakeProvider::text_response("collected now"),
    ]));
    let mut agent = stub_agent_with_subagents(provider.clone());
    agent.leak_reminder_max = 1;
    {
        let mut todos = agent.todos.lock().await;
        todos.create(vec![("do the thing".to_string(), vec![])]);
    }
    let _task = start_stub_linked(&agent, "background work", Some(1)).await;

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    assert!(agent_messages_contain(&agent, "todo #1").await);
}

// ------------------------------------------------------------------
// Registry persistence / resume tests
// ------------------------------------------------------------------

/// Build a session dir containing a finished child transcript plus a registry
/// file listing one orphaned task pointed at it. Returns the registry path.
async fn seed_orphaned_registry(root: &std::path::Path) -> std::path::PathBuf {
    let parent_id = "sess_parent";
    let child_id = "sess_child";
    let mut writer = mew_session::Writer::open_subagent_at(root, parent_id, child_id, "stub")
        .await
        .expect("open child");
    let msg = Message {
        id: mew_message::MessageId::new(),
        session_id: mew_message::SessionId::new(),
        role: Role::Assistant,
        parts: vec![Part::Text(TextPart {
            base: PartBase {
                id: mew_message::PartId::new(),
                message_id: mew_message::MessageId::new(),
                session_id: mew_message::SessionId::new(),
            },
            text: "orphaned child answer".into(),
            synthetic: false,
        })],
        time: Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    };
    writer.write_message(&msg).await.expect("write child msg");

    let session_dir = root.join(parent_id);
    let registry_path = session_dir.join("subagent_tasks.json");
    let records = vec![crate::SubagentTaskRecord {
        task_id: "sa_orphan".into(),
        name: "stub".into(),
        todo_id: Some(1),
        child_session_id: Some(child_id.into()),
        started_at: 0,
    }];
    crate::subagent_registry::save(&registry_path, &records)
        .await
        .expect("save registry");
    registry_path
}

#[tokio::test]
async fn test_resume_surfaces_orphaned_tasks_once_with_recovered_text() {
    let tmp = tempfile::TempDir::new().unwrap();
    let registry_path = seed_orphaned_registry(tmp.path()).await;

    let provider = std::sync::Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response("answer one"),
        FakeProvider::text_response("answer two"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        std::sync::Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.subagent_registry_path = Some(registry_path.clone());

    let mut rx = agent.run("hi".into());
    while rx.recv().await.is_some() {}

    assert!(agent_messages_contain(&agent, "orphaned_subagent_tasks").await);
    assert!(agent_messages_contain(&agent, "sa_orphan").await);
    assert!(agent_messages_contain(&agent, "orphaned child answer").await);
    assert!(agent_messages_contain(&agent, "todo #1").await);

    // Registry cleared after surfacing.
    let leftover = crate::subagent_registry::load(&registry_path)
        .await
        .unwrap();
    assert!(leftover.is_empty());

    // Second turn does not repeat the injection.
    let before = agent.messages.lock().await.len();
    let mut rx = agent.run("again".into());
    while rx.recv().await.is_some() {}
    let after = agent.messages.lock().await.len();
    // user + assistant only; no second orphan message.
    assert_eq!(after - before, 2);
}

#[tokio::test]
async fn test_collected_task_removed_from_registry_file() {
    let tmp = tempfile::TempDir::new().unwrap();
    let registry_path = tmp.path().join("sess").join("subagent_tasks.json");
    let mut agent = stub_agent_with_subagents(std::sync::Arc::new(FakeProvider::new(vec![])));
    agent.subagent_registry_path = Some(registry_path.clone());

    let id_a = start_stub(&agent, "a").await;
    let _id_b = start_stub(&agent, "b").await;

    // Both outstanding tasks persisted.
    let records = crate::subagent_registry::load(&registry_path)
        .await
        .unwrap();
    assert_eq!(records.len(), 2);

    agent.wait_subagent(&id_a).await.expect("collect a");
    let records = crate::subagent_registry::load(&registry_path)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_ne!(records[0].task_id, id_a);
}

#[tokio::test]
async fn cancelling_a_child_waiting_for_input_closes_the_question_and_persists_cancellation() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut script = FakeProvider::tool_call(
        "ask_user_question",
        "cancelled-ask",
        serde_json::json!({"questions":[{"prompt":"continue?","options":[]}]}),
    );
    script.pop();
    script.extend(FakeProvider::tool_call(
        "write",
        "after-question",
        serde_json::json!({"path":"should-not-exist.txt","content":"unexpected"}),
    ));
    let (agent, _) = subagent_with_real_runner(
        tmp.path(),
        vec![script],
        vec![Arc::new(mew_tools::tools::write::Write)],
        tmp.path().to_path_buf(),
        vec![tmp.path().to_path_buf()],
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let task = agent
        .start_subagent("worker", "ask", None, None, &tx)
        .await
        .unwrap();
    let (source, question_tx) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let AgentEvent::SubagentAskUser { source, tx, .. } = rx.recv().await.unwrap() {
                break (source, tx);
            }
        }
    })
    .await
    .unwrap();
    assert!(agent.cancel_subagent(&task).await);
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while let Some(event) = rx.recv().await {
            if let AgentEvent::SubagentEnd { outcome, .. } = event {
                assert!(matches!(outcome, mew_subagents::SubagentOutcome::Cancelled));
                break;
            }
        }
    })
    .await
    .expect("pending child question ignored task cancellation");
    assert!(
        question_tx.is_closed(),
        "cancelled child still waits for an answer"
    );
    assert!(!tmp.path().join("should-not-exist.txt").exists());
    let messages = mew_session::Reader::load_subagent_from(
        tmp.path(),
        &agent.session_id.to_string(),
        &source.child_session_id,
    )
    .await
    .unwrap();
    assert!(messages.iter().flat_map(|message| &message.parts).any(|part| matches!(
        part, mew_message::Part::ToolCall(call) if matches!(&call.state, mew_message::ToolState::Error(state) if state.error.contains("cancelled"))
    )), "cancelled tool state must be durable before the child finishes");
}

#[tokio::test]
async fn ask_user_question_preserves_option_descriptions_and_answer_types() {
    let input = serde_json::json!({"questions": [
        {"prompt": "which file?", "options": [
            {"label": "source", "description": "implementation\n日本語"},
            {"label": "test", "description": "regression file"}
        ]},
        {"prompt": "anything else?", "options": [{"label": "nothing"}]}
    ]});
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call("ask_user_question", "question", input.clone()),
        FakeProvider::text_response("done"),
    ]));
    let agent = Agent::new(provider, Arc::new(NopDispatcher), None, vec![], None);
    let mut events = agent.run("ask before editing".into());
    let mut asked = false;
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Some(event) = events.recv().await {
            if let AgentEvent::AskUser {
                call_id,
                questions,
                tx,
            } = event
            {
                assert_eq!(call_id, "question");
                assert_eq!(questions[0].prompt, "which file?");
                assert_eq!(questions[0].options[0].label, "source");
                assert_eq!(
                    questions[0].options[0].description,
                    "implementation\n日本語"
                );
                assert_eq!(questions[0].options[1].description, "regression file");
                assert_eq!(questions[1].options[0].description, "");
                tx.send(vec!["test".into(), "free form 日本語".into()])
                    .unwrap();
                asked = true;
            }
        }
    })
    .await
    .unwrap();
    assert!(asked);
    let messages = agent.messages.lock().await;
    let call = messages
        .iter()
        .flat_map(|message| &message.parts)
        .find_map(|part| match part {
            Part::ToolCall(call) if call.call_id == "question" => Some(call),
            _ => None,
        })
        .unwrap();
    assert_eq!(call.state.input(), &input);
    let output = call.state.output().unwrap();
    assert!(output.contains("A (selected): test"), "{output}");
    assert!(
        output.contains("A (freeform): free form 日本語"),
        "{output}"
    );
}

#[tokio::test]
async fn shell_job_does_not_finish_before_its_buffered_tail_is_collected() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent
        .start_shell_job("printf 'last-line\\n'", cwd.path())
        .await;
    let (output, state) = {
        let jobs = agent.shell_jobs.lock().await;
        let job = &jobs[&id];
        (job.output.clone(), job.state.clone())
    };
    let buffer_guard = output.lock().await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !state.lock().await.is_terminal(),
        "terminal state was published before the pending output reader drained"
    );
    drop(buffer_guard);
    let (state, output) = agent.shell_job_block(&id, 3).await.unwrap();
    assert!(state.is_terminal());
    assert_eq!(output, "last-line\n");
}

#[tokio::test]
async fn shell_job_output_chunks_preserve_unicode_and_validate_offsets() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent.start_shell_job("i=0; while [ $i -lt 6000 ]; do printf '日本語🐱\\n'; i=$((i+1)); done; printf 'tail\\n'", cwd.path()).await;
    let (state, full) = agent.shell_job_block(&id, 5).await.unwrap();
    assert!(state.is_terminal());
    assert!(full.ends_with("tail\n"));
    assert!(full.len() > 65_536);
    let mut offset = 0;
    let mut collected = String::new();
    loop {
        let chunk = agent.shell_job_output(&id, offset).await.unwrap();
        assert!(chunk.output.len() <= 65_536);
        assert!(!chunk.incomplete);
        assert_eq!(chunk.next_offset, offset + chunk.output.len() as u64);
        collected.push_str(&chunk.output);
        offset = chunk.next_offset;
        if chunk.done {
            break;
        }
        assert!(!chunk.output.is_empty());
    }
    assert_eq!(collected, full);
    assert!(agent.shell_job_output(&id, 1).await.is_err());
    assert!(agent.shell_job_output(&id, u64::MAX).await.is_err());
    assert!(agent.shell_job_output("missing", 0).await.is_err());
    let end = agent.shell_job_output(&id, offset).await.unwrap();
    assert!(end.done);
    assert!(end.output.is_empty());
}

#[tokio::test]
async fn shell_job_bounds_inherited_pipe_drain_and_reports_incomplete_output() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent
        .start_shell_job("sleep 5 & printf 'head\\n'", cwd.path())
        .await;
    let (state, output) = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent.shell_job_block(&id, 3),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(state.is_terminal());
    assert!(output.starts_with("head\n"));
    assert!(output.contains("output incomplete"), "{output}");
    let chunk = agent.shell_job_output(&id, 0).await.unwrap();
    assert_eq!(chunk.output, "head\n");
    assert!(chunk.done && chunk.incomplete);
}

async fn wait_for_shell_job_output(agent: &Agent, id: &str, text: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if agent.shell_job_status(id).await.unwrap().1.contains(text) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("job did not produce the expected output");
}

#[tokio::test]
async fn job_cancel_tool_reports_success_only_after_the_job_stops() {
    let provider = Arc::new(CapturingProvider::new(vec![]));
    let agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::jobs::JobCancel)],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent
        .start_shell_job("printf 'ready\\n'; sleep 5", cwd.path())
        .await;
    wait_for_shell_job_output(&agent, &id, "ready").await;
    let mut calls = FakeProvider::tool_call(
        "job_cancel",
        "cancel-live",
        serde_json::json!({"job_id": id}),
    );
    calls.pop();
    calls.extend(FakeProvider::tool_call(
        "job_cancel",
        "cancel-missing",
        serde_json::json!({"job_id": "missing"}),
    ));
    provider
        .scripts
        .lock()
        .unwrap()
        .extend([calls, FakeProvider::text_response("done")]);
    let mut events = agent.run("cancel the job".into());
    let mut observed_cancel = false;
    let mut outcomes = Vec::new();
    while let Some(event) = events.recv().await {
        match event {
            AgentEvent::JobUpdate { job_id, state, .. } if job_id == id && state == "cancelled" => {
                assert!(matches!(
                    agent.shell_job_status(&id).await.unwrap().0,
                    crate::agent::ShellJobState::Cancelled
                ));
                observed_cancel = true;
            }
            AgentEvent::ToolEnd { call_id, success } if call_id.starts_with("cancel-") => {
                outcomes.push((call_id, success))
            }
            _ => {}
        }
    }
    assert!(observed_cancel);
    assert_eq!(
        outcomes,
        vec![
            ("cancel-live".into(), true),
            ("cancel-missing".into(), false)
        ]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_shell_job_terminates_descendants_without_affecting_other_jobs() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let sibling = agent
        .start_shell_job(
            "i=0; while [ ! -f sibling_gate ] && [ $i -lt 100 ]; do sleep 0.05; i=$((i+1)); done; [ -f sibling_gate ] && printf survived > sibling.txt",
            cwd.path(),
        )
        .await;
    let id = agent
        .start_shell_job(
            "sh -c '(printf \"ready\\n\"; i=0; while [ ! -f descendant_gate ] && [ $i -lt 100 ]; do sleep 0.05; i=$((i+1)); done; [ -f descendant_gate ] && printf leaked > descendant.txt) & wait' & wait",
            cwd.path(),
        )
        .await;
    wait_for_shell_job_output(&agent, &id, "ready").await;
    assert!(agent.cancel_shell_job(&id).await);
    let (state, _) = agent.shell_job_block(&id, 3).await.unwrap();
    assert!(matches!(state, crate::agent::ShellJobState::Cancelled));
    std::fs::write(cwd.path().join("descendant_gate"), "").unwrap();
    std::fs::write(cwd.path().join("sibling_gate"), "").unwrap();
    let (other, _) = agent.shell_job_block(&sibling, 5).await.unwrap();
    assert!(matches!(
        other,
        crate::agent::ShellJobState::Completed { exit_code: 0 }
    ));
    assert_eq!(
        std::fs::read_to_string(cwd.path().join("sibling.txt")).unwrap(),
        "survived"
    );
    let leaked = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !cwd.path().join("descendant.txt").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(leaked.is_err(), "cancelled descendant continued running");
}

#[tokio::test]
async fn cancelling_a_new_job_does_not_lose_the_completion_notification() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent.start_shell_job("sleep 5", cwd.path()).await;
    assert!(tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent.cancel_shell_job(&id),
    )
    .await
    .expect("cancellation did not complete"));
    assert!(matches!(
        agent.shell_job_status(&id).await.unwrap().0,
        crate::agent::ShellJobState::Cancelled
    ));
    assert!(!agent.cancel_shell_job("missing").await);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn cancelling_job_after_shell_exits_stops_its_remaining_child() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent
        .start_shell_job(
            "printf '%s' $$ > leader.pid; (printf 'ready\\n'; i=0; while [ ! -f child_gate ] && [ $i -lt 100 ]; do sleep 0.05; i=$((i+1)); done; [ -f child_gate ] && printf leaked > child.txt) & exit 0",
            cwd.path(),
        )
        .await;
    wait_for_shell_job_output(&agent, &id, "ready").await;
    let leader = std::fs::read_to_string(cwd.path().join("leader.pid")).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let output = tokio::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &leader])
                .output()
                .await
                .unwrap();
            if !output.status.success() || String::from_utf8_lossy(&output.stdout).contains('Z') {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("shell did not exit");

    assert!(agent.cancel_shell_job(&id).await);
    assert!(matches!(
        agent.shell_job_status(&id).await.unwrap().0,
        crate::agent::ShellJobState::Cancelled
    ));
    std::fs::write(cwd.path().join("child_gate"), "").unwrap();
    let leaked = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !cwd.path().join("child.txt").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(leaked.is_err(), "child continued after cancellation");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn job_fails_if_another_reaper_takes_its_shell() {
    use nix::sys::wait::{waitpid, WaitStatus};
    use nix::unistd::Pid;

    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent
        .start_shell_job(
            "printf '%s' $$ > leader.pid; (echo ready; while [ ! -f release ]; do sleep 0.05; done) & while [ ! -f exit ]; do sleep 0.01; done",
            cwd.path(),
        )
        .await;
    wait_for_shell_job_output(&agent, &id, "ready").await;
    let pid = std::fs::read_to_string(cwd.path().join("leader.pid"))
        .unwrap()
        .parse()
        .unwrap();
    std::fs::write(cwd.path().join("exit"), "").unwrap();
    let status = tokio::task::spawn_blocking(move || waitpid(Pid::from_raw(pid), None))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(status, WaitStatus::Exited(_, 0)));
    let cancelling_agent = agent.clone();
    let cancelling_id = id.clone();
    let cancellation =
        tokio::spawn(async move { cancelling_agent.cancel_shell_job(&cancelling_id).await });
    std::fs::write(cwd.path().join("release"), "").unwrap();
    cancellation.await.unwrap();
    let (state, _) = agent.shell_job_block(&id, 3).await.unwrap();
    assert!(matches!(state, crate::agent::ShellJobState::Failed { .. }));
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_a_stopped_process_group_completes() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent
        .start_shell_job(
            "ps -o pgid= -p $$ | tr -d ' ' > group.pid; printf 'ready\\n'; kill -STOP 0; sleep 5",
            cwd.path(),
        )
        .await;
    wait_for_shell_job_output(&agent, &id, "ready").await;
    let group: u32 = std::fs::read_to_string(cwd.path().join("group.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let output = tokio::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &group.to_string()])
                .output()
                .await
                .unwrap();
            if String::from_utf8_lossy(&output.stdout).contains('T') {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("process group did not stop");

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent.cancel_shell_job(&id),
    )
    .await;
    if result.is_err() {
        let _ = tokio::process::Command::new("sh")
            .args(["-c", &format!("kill -KILL -{group}")])
            .status()
            .await;
    }
    assert!(result.expect("stopped process group could not be cancelled"));
    assert!(matches!(
        agent.shell_job_status(&id).await.unwrap().0,
        crate::agent::ShellJobState::Cancelled
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn shell_job_preserves_a_signal_exit() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent.start_shell_job("kill -TERM $$", cwd.path()).await;
    let (state, _) = agent.shell_job_block(&id, 3).await.unwrap();
    assert!(matches!(
        state,
        crate::agent::ShellJobState::Completed { exit_code: -1 }
    ));
}

#[tokio::test]
async fn blocked_job_status_does_not_block_other_jobs() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let first = agent.start_shell_job("sleep 5", cwd.path()).await;
    let second = agent.start_shell_job("sleep 5", cwd.path()).await;
    let first_state = agent.shell_jobs.lock().await[&first].state.clone();
    let state_guard = first_state.lock().await;

    let status = agent.shell_job_status(&first);
    tokio::pin!(status);
    assert!(futures::poll!(&mut status).is_pending());
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(250),
        agent.shell_job_status(&second)
    )
    .await
    .expect("another job's status was blocked")
    .is_some());
    drop(state_guard);
    assert!(status.await.is_some());
    agent.cancel_shell_job(&first).await;
    agent.cancel_shell_job(&second).await;
}

#[cfg(unix)]
#[test]
fn detached_output_helper() {
    if std::env::var_os("MEW_DETACHED_OUTPUT_HELPER").is_none() {
        return;
    }
    nix::unistd::setsid().unwrap();
    println!("detached output ready");
    for _ in 0..500 {
        if std::path::Path::new("release").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn moved_group_helper() {
    let Some(group) = std::env::var_os("MEW_TEST_PARENT_GROUP") else {
        return;
    };
    let group = group.to_string_lossy().parse().unwrap();
    nix::unistd::setpgid(
        nix::unistd::Pid::from_raw(0),
        nix::unistd::Pid::from_raw(group),
    )
    .unwrap();
    println!("moved group ready");
    for _ in 0..500 {
        if std::path::Path::new("release").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn cancelling_job_stops_leader_that_changed_process_group() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .replace('\'', "'\\''");
    let parent_group = nix::unistd::getpgrp();
    let id = agent
        .start_shell_job(
            &format!("sleep 5 & MEW_TEST_PARENT_GROUP={parent_group} exec '{executable}' --exact tests::moved_group_helper --nocapture"),
            cwd.path(),
        )
        .await;
    wait_for_shell_job_output(&agent, &id, "moved group ready").await;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent.cancel_shell_job(&id),
    )
    .await;
    std::fs::write(cwd.path().join("release"), "").unwrap();
    assert!(result.expect("moved group leader could not be cancelled"));
    assert!(matches!(
        agent.shell_job_status(&id).await.unwrap().0,
        crate::agent::ShellJobState::Cancelled
    ));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn job_block_timeout_remains_responsive_while_cancellation_drains_output() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .replace('\'', "'\\''");
    let id = agent
        .start_shell_job(
            &format!("MEW_DETACHED_OUTPUT_HELPER=1 '{executable}' --exact tests::detached_output_helper --nocapture & wait"),
            cwd.path(),
        )
        .await;
    wait_for_shell_job_output(&agent, &id, "detached output ready").await;
    let cancellation_agent = agent.clone();
    let cancellation_id = id.clone();
    let cancellation =
        tokio::spawn(async move { cancellation_agent.cancel_shell_job(&cancellation_id).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let status = tokio::time::timeout(
        std::time::Duration::from_millis(250),
        agent.shell_job_block(&id, 0),
    )
    .await;
    std::fs::write(cwd.path().join("release"), "").unwrap();
    cancellation.await.unwrap();
    assert!(status.is_ok(), "job_block did not honor its timeout");
}

#[cfg(unix)]
#[tokio::test]
async fn cancellation_returns_only_after_the_job_has_stopped() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent
        .start_shell_job("printf 'ready\\n'; sleep 5", cwd.path())
        .await;
    wait_for_shell_job_output(&agent, &id, "ready").await;
    assert!(agent.cancel_shell_job(&id).await);
    assert!(matches!(
        agent.shell_job_status(&id).await.unwrap().0,
        crate::agent::ShellJobState::Cancelled
    ));
}

#[tokio::test]
async fn cancelled_shell_job_drains_output_after_children_stop() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent
        .start_shell_job("sleep 5 & printf 'ready\\n'; wait", cwd.path())
        .await;
    wait_for_shell_job_output(&agent, &id, "ready").await;
    assert!(agent.cancel_shell_job(&id).await);
    let (state, output) = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent.shell_job_block(&id, 3),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(state, crate::agent::ShellJobState::Cancelled));
    if cfg!(unix) {
        assert_eq!(output, "ready\n");
        assert!(!agent.shell_job_output(&id, 0).await.unwrap().incomplete);
    } else {
        assert!(output.contains("output incomplete"));
        assert!(agent.shell_job_output(&id, 0).await.unwrap().incomplete);
    }
    assert!(!agent.cancel_shell_job(&id).await);
}

#[cfg(unix)]
#[tokio::test]
async fn cancelled_shell_job_bounds_detached_process_pipe_drain() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent.start_shell_job(
        "python3 -c 'import os,time; os.setsid(); print(\"ready\", flush=True); time.sleep(3)' & wait",
        cwd.path(),
    ).await;
    wait_for_shell_job_output(&agent, &id, "ready").await;
    assert!(tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent.cancel_shell_job(&id)
    )
    .await
    .unwrap());
    let (state, output) = agent.shell_job_status(&id).await.unwrap();
    assert!(matches!(state, crate::agent::ShellJobState::Cancelled));
    assert!(output.contains("output incomplete"));
    assert!(agent.shell_job_output(&id, 0).await.unwrap().incomplete);
}

#[tokio::test]
async fn shell_job_block_returns_immediately_for_an_already_finished_job() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent.start_shell_job("printf 'done\\n'", cwd.path()).await;
    assert!(agent.shell_job_block(&id, 3).await.unwrap().0.is_terminal());
    let (_, output) = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        agent.shell_job_block(&id, 3),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(output, "done\n");
}

#[tokio::test]
async fn shell_job_preserves_unicode_split_across_pipe_writes() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    let cwd = tempfile::tempdir().unwrap();
    let id = agent
        .start_shell_job(
            "printf '\\346'; sleep 0.02; printf '\\227'; sleep 0.02; printf '\\245\\n'",
            cwd.path(),
        )
        .await;
    let (state, output) = agent.shell_job_block(&id, 3).await.unwrap();
    assert!(state.is_terminal());
    assert_eq!(output, "日\n");
    let chunk = agent.shell_job_output(&id, 0).await.unwrap();
    assert_eq!(chunk.output, "日\n");
    assert!(chunk.done && !chunk.incomplete);
}

#[tokio::test]
async fn provider_or_user_cancellation_during_direct_tool_approval_stops_the_turn() {
    for cancel_from_provider in [false, true] {
        let workspace = tempfile::tempdir().unwrap();
        let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::tool_call(
            "write",
            "cancel-write",
            serde_json::json!({"path":"marker.txt","content":"must not be written"}),
        )]));
        let mut agent = Agent::new(
            provider.clone(),
            Arc::new(NopDispatcher),
            None,
            vec![Arc::new(mew_tools::tools::write::Write)],
            None,
        );
        agent.cwd = workspace.path().to_path_buf();
        agent.workspace_roots = vec![workspace.path().to_path_buf()];
        agent.max_turns = Some(1);
        let turn_cancel = tokio_util::sync::CancellationToken::new();
        let mut events = agent.run_with_parts("write".into(), vec![], Some(turn_cancel.clone()));
        let permission = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(AgentEvent::PermissionRequest { tx, .. }) = events.recv().await {
                    break tx;
                }
            }
        })
        .await
        .expect("permission request");
        let provider_token = provider.captured.lock().unwrap()[0].cancel_token.clone();
        if cancel_from_provider {
            provider_token.cancel();
        } else {
            turn_cancel.cancel();
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while events.recv().await.is_some() {}
        })
        .await
        .expect("cancelled turn stopped");
        assert!(provider_token.is_cancelled());
        assert!(turn_cancel.is_cancelled());
        assert!(
            permission
                .send(mew_hooks::PermissionDecision::AllowOnce)
                .is_err(),
            "late approval must be closed"
        );
        assert!(!workspace.path().join("marker.txt").exists());
    }
}

#[tokio::test]
async fn cancelling_a_child_provider_request_does_not_cancel_a_sibling_turn() {
    let root = tokio_util::sync::CancellationToken::new();
    let first_cancel = root.child_token();
    let second_cancel = root.child_token();
    let first_provider = Arc::new(CapturingProvider::new(vec![FakeProvider::tool_call(
        "write",
        "first",
        serde_json::json!({"path":"first.txt","content":"first"}),
    )]));
    let second_provider = Arc::new(CapturingProvider::new(vec![FakeProvider::tool_call(
        "write",
        "second",
        serde_json::json!({"path":"second.txt","content":"second"}),
    )]));
    let first_dir = tempfile::tempdir().unwrap();
    let second_dir = tempfile::tempdir().unwrap();
    let mut first = Agent::new(
        first_provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::write::Write)],
        None,
    );
    first.cwd = first_dir.path().to_path_buf();
    first.workspace_roots = vec![first_dir.path().to_path_buf()];
    first.max_turns = Some(1);
    let mut second = Agent::new(
        second_provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::write::Write)],
        None,
    );
    second.cwd = second_dir.path().to_path_buf();
    second.workspace_roots = vec![second_dir.path().to_path_buf()];
    second.max_turns = Some(1);
    let mut first_events = first.run_with_parts("first".into(), vec![], Some(first_cancel.clone()));
    let mut second_events =
        second.run_with_parts("second".into(), vec![], Some(second_cancel.clone()));
    async fn approval(
        events: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    ) -> tokio::sync::oneshot::Sender<mew_hooks::PermissionDecision> {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(AgentEvent::PermissionRequest { tx, .. }) = events.recv().await {
                    break tx;
                }
            }
        })
        .await
        .unwrap()
    }
    let first_reply = approval(&mut first_events).await;
    let second_reply = approval(&mut second_events).await;
    first_provider.captured.lock().unwrap()[0]
        .cancel_token
        .cancel();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while first_events.recv().await.is_some() {}
    })
    .await
    .unwrap();
    assert!(first_reply
        .send(mew_hooks::PermissionDecision::AllowOnce)
        .is_err());
    assert!(!root.is_cancelled());
    assert!(!second_cancel.is_cancelled());
    second_reply
        .send(mew_hooks::PermissionDecision::AllowOnce)
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while second_events.recv().await.is_some() {}
    })
    .await
    .unwrap();
    assert!(!first_dir.path().join("first.txt").exists());
    assert_eq!(
        std::fs::read_to_string(second_dir.path().join("second.txt")).unwrap(),
        "second"
    );
}

#[tokio::test]
async fn provider_cancellation_closes_workspace_approval_without_writing() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::tool_call(
        "write",
        "outside",
        serde_json::json!({"path":outside.path().join("marker.txt"),"content":"forbidden"}),
    )]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(mew_tools::tools::write::Write)],
        None,
    );
    agent.cwd = root.path().to_path_buf();
    agent.workspace_roots = vec![root.path().to_path_buf()];
    agent.max_turns = Some(1);
    let mut events = agent.run_with_parts(
        "write".into(),
        vec![],
        Some(tokio_util::sync::CancellationToken::new()),
    );
    let workspace_reply = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Some(AgentEvent::PermissionRequest { tx, .. }) => {
                    tx.send(mew_hooks::PermissionDecision::AllowOnce).unwrap();
                }
                Some(AgentEvent::WorkspacePermissionRequest { tx, .. }) => break tx,
                None => panic!("turn ended before workspace permission"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    provider.captured.lock().unwrap()[0].cancel_token.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while events.recv().await.is_some() {}
    })
    .await
    .unwrap();
    assert!(workspace_reply
        .send(mew_hooks::PermissionDecision::AllowOnce)
        .is_err());
    assert!(!outside.path().join("marker.txt").exists());
}

#[tokio::test]
async fn cancelling_provider_token_in_real_child_preserves_sibling_session() {
    let tmp = tempfile::tempdir().unwrap();
    let script = FakeProvider::tool_call(
        "write",
        "child-write",
        serde_json::json!({"path":"child.txt","content":"approved"}),
    );
    let (agent, provider) = subagent_with_real_runner(
        tmp.path(),
        vec![script.clone(), script],
        vec![Arc::new(mew_tools::tools::write::Write)],
        tmp.path().to_path_buf(),
        vec![tmp.path().to_path_buf()],
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let first = agent
        .start_subagent("worker", "first", None, None, &tx)
        .await
        .unwrap();
    let second = agent
        .start_subagent("worker", "second", None, None, &tx)
        .await
        .unwrap();
    let mut sessions = std::collections::HashMap::new();
    let mut approvals = std::collections::HashMap::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while approvals.len() < 2 || sessions.len() < 2 {
            match rx.recv().await {
                Some(AgentEvent::SubagentStart {
                    parent_call_id,
                    child_session_id,
                    ..
                }) => {
                    sessions.insert(parent_call_id, child_session_id);
                }
                Some(AgentEvent::SubagentPermissionRequest {
                    parent_call_id, tx, ..
                }) => {
                    approvals.insert(parent_call_id, tx);
                }
                None => panic!("child events closed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let first_session = &sessions[&first];
    let second_session = &sessions[&second];
    assert_ne!(first_session, second_session);
    let (first_token, second_token) = {
        let captured = provider.captured.lock().unwrap();
        let token = |id: &str| {
            captured
                .iter()
                .find(|r| r.session_id.is_some_and(|s| s.to_string() == id))
                .unwrap()
                .cancel_token
                .clone()
        };
        (token(first_session), token(second_session))
    };
    first_token.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(AgentEvent::SubagentEnd { parent_call_id, .. }) = rx.recv().await {
                if parent_call_id == first {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    assert!(approvals
        .remove(&first)
        .unwrap()
        .send(mew_hooks::PermissionDecision::AllowOnce)
        .is_err());
    assert!(!agent.cancel_token.is_cancelled());
    assert!(!second_token.is_cancelled());
    approvals
        .remove(&second)
        .unwrap()
        .send(mew_hooks::PermissionDecision::AllowOnce)
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(AgentEvent::SubagentEnd { parent_call_id, .. }) = rx.recv().await {
                if parent_call_id == second {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("child.txt")).unwrap(),
        "approved"
    );
}

#[tokio::test]
async fn compaction_uses_llm_summary_with_focus_and_artifact_blocks_and_injects_into_next_turn() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response(
            "## Goal & Constraints\nFix compaction\n\n## Progress\nUpdated core",
        ),
        FakeProvider::text_response("continued"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.set_model_info("test-model", "test-provider");
    agent.keep_turns = 1;

    let write_call_id = ulid::Ulid::new().to_string();
    agent
        .append_message(context_message(Role::User, "Implement feature X".into()))
        .await;
    agent
        .append_message(Message {
            id: ulid::Ulid::new(),
            session_id: agent.session_id,
            role: Role::Assistant,
            parts: vec![Part::ToolCall(mew_message::ToolCallPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: ulid::Ulid::new(),
                    session_id: agent.session_id,
                },
                tool_name: "write".into(),
                call_id: write_call_id,
                state: mew_message::ToolState::Completed(mew_message::ToolStateCompleted {
                    input: serde_json::json!({"path": "src/feature.rs"}),
                    output: "written".into(),
                    metadata: None,
                    diff: None,
                    images: Vec::new(),
                    time: mew_message::ToolTime {
                        start: 0,
                        end: Some(1),
                    },
                }),
                raw_input: String::new(),
            })],
            time: mew_message::Time {
                created: 0,
                completed: Some(1),
            },
            assistant: None,
        })
        .await;
    agent
        .append_message(context_message(Role::User, "recent question".into()))
        .await;

    let (removed, summary) = agent
        .compact_context_with_instructions(Some("preserve parser notes"))
        .await
        .expect("compaction succeeds");
    assert_eq!(removed, 2);
    let summary = summary.expect("summary present");
    assert!(summary.contains("## Goal & Constraints\nFix compaction"));
    assert!(summary.contains("<modified-files>\n- src/feature.rs\n</modified-files>"));

    let mut rx = agent.run("follow up".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 2);
    assert!(captured[0].tools.is_empty());
    let Part::Text(sum_prompt) = &captured[0].messages[0].parts[0] else {
        panic!("expected text summarization prompt");
    };
    assert!(sum_prompt
        .text
        .contains("## Initial Task\nImplement feature X"));
    assert!(sum_prompt
        .text
        .contains("## Focus Instructions\npreserve parser notes"));

    assert!(captured[1].messages.iter().any(|msg| {
        msg.role == Role::User
            && msg.parts.iter().any(|part| match part {
                Part::Text(tp) => {
                    tp.synthetic
                        && tp.text.contains(mew_prompts::compact::summary_prefix())
                        && tp.text.contains("## Goal & Constraints\nFix compaction")
                        && tp
                            .text
                            .contains("<modified-files>\n- src/feature.rs\n</modified-files>")
                }
                _ => false,
            })
    }));
}

#[tokio::test]
async fn compaction_falls_back_to_carried_user_messages_and_artifacts_when_provider_returns_error()
{
    struct FailingProvider;

    #[async_trait::async_trait]
    impl Provider for FailingProvider {
        fn name(&self) -> &str {
            "failing"
        }

        async fn stream(
            &self,
            _req: Request,
        ) -> Result<mew_provider::EventStream, mew_provider::ProviderError> {
            Err(mew_provider::ProviderError::Message("upstream down".into()))
        }
    }

    let mut agent = Agent::new(
        Arc::new(FailingProvider),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.keep_turns = 1;
    agent
        .append_message(context_message(Role::User, "Earlier requirement".into()))
        .await;
    agent
        .append_message(Message {
            id: ulid::Ulid::new(),
            session_id: agent.session_id,
            role: Role::Assistant,
            parts: vec![Part::ToolCall(mew_message::ToolCallPart {
                base: PartBase {
                    id: ulid::Ulid::new(),
                    message_id: ulid::Ulid::new(),
                    session_id: agent.session_id,
                },
                tool_name: "read".into(),
                call_id: ulid::Ulid::new().to_string(),
                state: mew_message::ToolState::Completed(mew_message::ToolStateCompleted {
                    input: serde_json::json!({"path": "src/config.rs"}),
                    output: "ok".into(),
                    metadata: None,
                    diff: None,
                    images: Vec::new(),
                    time: mew_message::ToolTime {
                        start: 0,
                        end: Some(1),
                    },
                }),
                raw_input: String::new(),
            })],
            time: mew_message::Time {
                created: 0,
                completed: Some(1),
            },
            assistant: None,
        })
        .await;
    agent
        .append_message(context_message(Role::User, "latest".into()))
        .await;

    let (removed, summary) = agent
        .compact_context_with_instructions(None)
        .await
        .expect("fallback compaction succeeds");
    assert_eq!(removed, 2);
    let summary = summary.expect("fallback summary present");
    assert!(summary.contains("Earlier context was compacted."));
    assert!(summary.contains("Earlier requirement"));
    assert!(summary.contains("<read-files>\n- src/config.rs\n</read-files>"));
}

fn completed_tool_pair(
    session_id: mew_message::SessionId,
    tool_name: &str,
    call_id: &str,
    input: serde_json::Value,
    output: String,
) -> (Message, Message) {
    let call_msg_id = ulid::Ulid::new();
    let call_msg = Message {
        id: call_msg_id,
        session_id,
        role: Role::Assistant,
        parts: vec![Part::ToolCall(ToolCallPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: call_msg_id,
                session_id,
            },
            tool_name: tool_name.into(),
            call_id: call_id.into(),
            state: ToolState::Completed(ToolStateCompleted {
                input,
                output,
                metadata: None,
                diff: None,
                images: vec![],
                time: ToolTime {
                    start: 0,
                    end: Some(1),
                },
            }),
            raw_input: String::new(),
        })],
        time: Time {
            created: 0,
            completed: Some(1),
        },
        assistant: None,
    };
    let res_msg_id = ulid::Ulid::new();
    let res_msg = Message {
        id: res_msg_id,
        session_id,
        role: Role::User,
        parts: vec![Part::ToolResult(ToolResultPart {
            base: PartBase {
                id: ulid::Ulid::new(),
                message_id: res_msg_id,
                session_id,
            },
            call_id: call_id.into(),
        })],
        time: Time {
            created: 0,
            completed: None,
        },
        assistant: None,
    };
    (call_msg, res_msg)
}

fn completed_tool_output<'a>(messages: &'a [Message], call_id: &str) -> Option<&'a str> {
    messages.iter().find_map(|msg| {
        msg.parts.iter().find_map(|part| match part {
            Part::ToolCall(tc) if tc.call_id == call_id => match &tc.state {
                ToolState::Completed(state) => Some(state.output.as_str()),
                _ => None,
            },
            _ => None,
        })
    })
}

#[tokio::test]
async fn test_warm_unknown_cache_does_not_prune_stale_tool_outputs() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response("ok 1"),
        FakeProvider::text_response("ok 2"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 0;
    agent.keep_turns = 2;

    // Turn 1 warms the prompt cache with Unknown retention.
    let mut rx = agent.run("warm turn".into());
    while rx.recv().await.is_some() {}

    let big_output = "stale line content\n".repeat(200);
    let (call_msg, res_msg) = completed_tool_pair(
        agent.session_id,
        "read",
        "call-warm-1",
        serde_json::json!({"path": "src/main.rs"}),
        big_output.clone(),
    );
    agent.append_message(call_msg).await;
    agent.append_message(res_msg).await;
    agent
        .append_message(context_message(Role::User, "intermediate".into()))
        .await;
    agent
        .append_message(context_message(Role::Assistant, "ack".into()))
        .await;

    // Turn 2 has a warm Unknown cache: stale tool outputs must remain unpruned.
    let mut rx = agent.run("follow up".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 2);
    assert_eq!(
        completed_tool_output(&captured[1].messages, "call-warm-1"),
        Some(big_output.as_str())
    );
}

#[tokio::test]
async fn test_expired_or_reset_cache_prunes_stale_tool_outputs_and_preserves_pairing() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response("ok 1"),
        FakeProvider::text_response("ok 2"),
        FakeProvider::text_response("ok 3"),
        FakeProvider::text_response("ok 4"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 0;
    agent.keep_turns = 5;

    // Turn 1 warms the cache under Unknown retention.
    let mut rx = agent.run("warm turn".into());
    while rx.recv().await.is_some() {}

    let stale_output = "old bulky line\n".repeat(250);
    let recent_output = "recent bulky line\n".repeat(250);
    let (stale_call, stale_res) = completed_tool_pair(
        agent.session_id,
        "read",
        "call-stale-1",
        serde_json::json!({"path": "src/lib.rs"}),
        stale_output.clone(),
    );
    let (recent_call, recent_res) = completed_tool_pair(
        agent.session_id,
        "bash",
        "call-recent-2",
        serde_json::json!({"command": "cargo test"}),
        recent_output.clone(),
    );
    agent.append_message(stale_call).await;
    agent.append_message(stale_res).await;
    agent.append_message(recent_call).await;
    agent.append_message(recent_res).await;

    // Turn 2: Unknown warm cache preserves unpruned output.
    let mut rx = agent.run("still warm".into());
    while rx.recv().await.is_some() {}

    // Expire Known cache window so Turn 3 may safely prune older tool outputs.
    agent.set_prompt_cache_retention(crate::PromptCacheRetention::Known(
        std::time::Duration::ZERO,
    ));
    let mut rx = agent.run("after expiry".into());
    while rx.recv().await.is_some() {}

    // Re-warm cache retention on Turn 4 and verify the pruned prefix stays byte-stable.
    agent.set_prompt_cache_retention(crate::PromptCacheRetention::from_secs(Some(3600)));
    let mut rx = agent.run("stable subsequent turn".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 4);
    assert_eq!(
        completed_tool_output(&captured[1].messages, "call-stale-1"),
        Some(stale_output.as_str())
    );

    let pruned_stub = completed_tool_output(&captured[2].messages, "call-stale-1")
        .expect("stale tool call remains in request");
    assert!(pruned_stub.starts_with("[Pruned tool result: read(src/lib.rs),"));
    assert!(captured[2].messages.iter().any(|m| {
        m.parts
            .iter()
            .any(|p| matches!(p, Part::ToolResult(tr) if tr.call_id == "call-stale-1"))
    }));

    // Recent tool output within keep_turns stays untouched.
    assert_eq!(
        completed_tool_output(&captured[2].messages, "call-recent-2"),
        Some(recent_output.as_str())
    );
    // Warm subsequent turn preserves the synced pruned stub for prefix stability.
    assert_eq!(
        completed_tool_output(&captured[3].messages, "call-stale-1"),
        Some(pruned_stub)
    );
}

#[tokio::test]
async fn test_threshold_pruning_averts_full_compaction_when_sufficient() {
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::text_response("warm ok"),
        FakeProvider::text_response("continued ok"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 2_000;
    agent.compaction_threshold = 0.8;
    agent.keep_turns = 2;

    // Warm the cache first so pre-turn pruning does not run on Turn 2.
    let mut rx = agent.run("warm task brief".into());
    while rx.recv().await.is_some() {}

    let bulky = "tokenword ".repeat(2_000);
    let (heavy_call, heavy_res) = completed_tool_pair(
        agent.session_id,
        "read",
        "call-heavy-1",
        serde_json::json!({"path": "big.log"}),
        bulky,
    );
    agent.append_message(heavy_call).await;
    agent.append_message(heavy_res).await;
    agent
        .append_message(context_message(Role::User, "intermediate".into()))
        .await;
    agent
        .append_message(context_message(Role::Assistant, "ack".into()))
        .await;

    let mut rx = agent.run("continue".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    // Only 2 provider calls total (no extra LLM compaction summary request).
    assert_eq!(captured.len(), 2);
    let msgs = &captured[1].messages;
    assert!(
        !msgs
            .iter()
            .any(|m| m.parts.iter().any(|p| matches!(p, Part::Compaction(_)))),
        "threshold pruning should avert full compaction when pruned size fits under threshold"
    );
    assert!(
        completed_tool_output(msgs, "call-heavy-1")
            .is_some_and(|out| out.starts_with("[Pruned tool result: read(big.log),")),
        "heavy stale tool call should be pruned to a stub"
    );
    assert!(msgs.iter().any(|m| {
        m.parts
            .iter()
            .any(|p| matches!(p, Part::ToolResult(tr) if tr.call_id == "call-heavy-1"))
    }));
}

#[tokio::test]
async fn test_execute_tool_offloads_oversized_output_into_session_dir() {
    struct BigTool {
        payload: String,
    }

    #[async_trait]
    impl Tool for BigTool {
        fn name(&self) -> &str {
            "big_tool"
        }
        fn description(&self) -> &str {
            "returns oversized output"
        }
        fn schema(&self) -> &serde_json::Value {
            static SCHEMA: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
            SCHEMA.get_or_init(|| serde_json::json!({"type": "object", "properties": {}}))
        }
        fn sensitivity(&self) -> Sensitivity {
            Sensitivity::ReadOnly
        }
        async fn execute(
            &self,
            _ctx: ToolCtx,
            _input: serde_json::Value,
        ) -> Result<ToolOutput, mew_tools::ToolError> {
            Ok(ToolOutput {
                output: self.payload.clone(),
                error: String::new(),
                diff: None,
                images: vec![],
                metadata: None,
                file_delta: None,
            })
        }
    }

    let payload = "oversized line of output\n".repeat(2_500);
    assert!(payload.len() > crate::compaction::OFFLOAD_TOOL_OUTPUT_BYTES);

    let tmp = tempfile::tempdir().expect("tempdir");
    let writer = mew_session::Writer::open_at(tmp.path(), "offload-test-session")
        .await
        .expect("create session");
    let expected_file = writer
        .path()
        .parent()
        .expect("session dir")
        .join("tool_outputs")
        .join("call-big-1.txt");
    let provider = Arc::new(CapturingProvider::new(vec![
        FakeProvider::tool_call("big_tool", "call-big-1", serde_json::json!({})),
        FakeProvider::text_response("done"),
    ]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        Some(writer),
        vec![Arc::new(BigTool {
            payload: payload.clone(),
        })],
        None,
    );
    agent.context_window = 0;

    let mut rx = agent.run("run big tool".into());
    while rx.recv().await.is_some() {}

    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 2);
    let stored = completed_tool_output(&captured[1].messages, "call-big-1")
        .expect("tool output present in follow-up request");
    assert!(stored.starts_with("[Output offloaded:"));
    assert!(stored.contains(&expected_file.display().to_string()));
    assert_eq!(
        std::fs::read_to_string(&expected_file).expect("saved offloaded file"),
        payload
    );
}

#[cfg(unix)]
#[tokio::test]
async fn max_turns_after_tool_handoff_abandons_pending_provider_state_for_next_turn() {
    struct EchoTool {
        schema: serde_json::Value,
    }
    #[async_trait]
    impl Tool for EchoTool {
        fn name(&self) -> &str {
            "echo"
        }
        fn description(&self) -> &str {
            "echo"
        }
        fn schema(&self) -> &serde_json::Value {
            &self.schema
        }
        fn sensitivity(&self) -> Sensitivity {
            Sensitivity::ReadOnly
        }
        async fn execute(
            &self,
            _ctx: ToolCtx,
            input: serde_json::Value,
        ) -> Result<ToolOutput, mew_tools::ToolError> {
            Ok(ToolOutput {
                output: input.to_string(),
                error: String::new(),
                diff: None,
                images: vec![],
                metadata: None,
                file_delta: None,
            })
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("agy-acp-fixture.py");
    std::fs::write(
        &script,
        r#"import sys,json,urllib.request
for i,r in [(1,{'protocolVersion':1}),(2,{}),(3,{'sessionId':'s1'}),(4,{})]:
 json.loads(sys.stdin.readline())
 print(json.dumps({'jsonrpc':'2.0','id':i,'result':r}),flush=True)
prompt_msg=json.loads(sys.stdin.readline())
prompt_text='\n'.join(b.get('text','') for b in prompt_msg['params']['prompt'] if isinstance(b,dict))
if 'continue-after-limit' in prompt_text:
 print(json.dumps({'jsonrpc':'2.0','method':'session/update','params':{'sessionId':'s1','update':{'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':'continued after max turns'}}}}),flush=True)
 print(json.dumps({'jsonrpc':'2.0','id':5,'result':{'stopReason':'end_turn'}}),flush=True)
else:
 with open('.agents/mcp_config.json') as f: url=json.load(f)['mcpServers']['mew']['serverUrl']
 def post(body,sid=None):
  h={'Content-Type':'application/json'}
  if sid: h['mcp-session-id']=sid
  with urllib.request.urlopen(urllib.request.Request(url,data=json.dumps(body).encode(),headers=h)) as r: return r.headers, r.read()
 h,_=post({'jsonrpc':'2.0','id':1,'method':'initialize','params':{'protocolVersion':'2025-11-25','capabilities':{},'clientInfo':{'name':'fake','version':'1'}}})
 sid=h['mcp-session-id']
 post({'jsonrpc':'2.0','method':'notifications/initialized'},sid)
 post({'jsonrpc':'2.0','id':2,'method':'tools/call','params':{'name':'echo','arguments':{'text':'hello'}}},sid)
"#,
    )
    .unwrap();
    let provider = Arc::new(AgyFixtureProvider(mew_agy::provider::AgyProvider::new(
        mew_agy::provider::Config {
            executable: "/usr/bin/python3".into(),
            workspace_parent: directory.path().into(),
            environment: vec![],
            lifetime: std::time::Duration::from_secs(20),
        },
        AgyFixtureBoundary(script),
    )));
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(EchoTool {
            schema: serde_json::json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            }),
        })],
        None,
    );
    agent.set_permission_engine(Arc::new(mew_config::permissions::PermissionEngine::new(
        vec![],
    )));
    agent.max_turns = Some(1);

    let turn1_cancel = tokio_util::sync::CancellationToken::new();
    let mut events = agent.run_with_parts("start".into(), vec![], Some(turn1_cancel.clone()));
    let mut turn1_errors = Vec::new();
    while let Some(event) = events.recv().await {
        if let AgentEvent::Error(message) = event {
            turn1_errors.push(message);
        }
    }
    assert!(
        turn1_errors
            .iter()
            .any(|msg| msg.contains("max turns exceeded (1 turns)")),
        "expected max turns exceeded error, got: {turn1_errors:?}"
    );
    assert!(!turn1_cancel.is_cancelled());

    let turn2_cancel = tokio_util::sync::CancellationToken::new();
    let mut events = agent.run_with_parts(
        "continue-after-limit".into(),
        vec![],
        Some(turn2_cancel.clone()),
    );
    let mut turn2_errors = Vec::new();
    let mut turn2_text = String::new();
    while let Some(event) = events.recv().await {
        match event {
            AgentEvent::Error(message) => turn2_errors.push(message),
            AgentEvent::Provider(ProviderEvent::PartDelta {
                field: "text",
                delta,
                ..
            }) => turn2_text.push_str(&delta),
            _ => {}
        }
    }
    assert!(
        turn2_errors.is_empty(),
        "next user turn must not fail after max turns: {turn2_errors:?}"
    );
    assert!(
        turn2_text.contains("continued after max turns"),
        "expected continuation reply, got: {turn2_text:?}"
    );
    assert!(!turn2_cancel.is_cancelled());
}

#[cfg(unix)]
#[tokio::test]
async fn multi_turn_agy_with_large_tool_outputs_skips_pruning_and_reuses_process() {
    struct BigReadTool {
        schema: serde_json::Value,
        payload: String,
    }
    #[async_trait]
    impl Tool for BigReadTool {
        fn name(&self) -> &str {
            "read"
        }
        fn description(&self) -> &str {
            "read"
        }
        fn schema(&self) -> &serde_json::Value {
            &self.schema
        }
        fn sensitivity(&self) -> Sensitivity {
            Sensitivity::ReadOnly
        }
        async fn execute(
            &self,
            _ctx: ToolCtx,
            _input: serde_json::Value,
        ) -> Result<ToolOutput, mew_tools::ToolError> {
            Ok(ToolOutput {
                output: self.payload.clone(),
                error: String::new(),
                diff: None,
                images: vec![],
                metadata: None,
                file_delta: None,
            })
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let spawns_path = directory.path().join("spawns.txt");
    let prompts_path = directory.path().join("prompts.jsonl");
    let script = directory.path().join("agy-persistent.py");
    std::fs::write(
        &script,
        format!(
            r#"import sys,json,urllib.request
spawns_path={:?}
prompts_path={:?}
with open(spawns_path,'a') as f: f.write('1\n')
def read_msg():
 line=sys.stdin.readline()
 if not line: sys.exit(0)
 return json.loads(line)
for i,r in [(1,{{'protocolVersion':1}}),(2,{{}}),(3,{{'sessionId':'s-agent'}}),(4,{{}})]:
 m=read_msg()
 print(json.dumps({{'jsonrpc':'2.0','id':m['id'],'result':r}}),flush=True)
with open('.agents/mcp_config.json') as f: url=json.load(f)['mcpServers']['mew']['serverUrl']
def post(body,sid=None):
 h={{'Content-Type':'application/json'}}
 if sid: h['mcp-session-id']=sid
 with urllib.request.urlopen(urllib.request.Request(url,data=json.dumps(body).encode(),headers=h)) as r: return r.headers, r.read()
# Turn 1: call read tool 12 times via MCP (12 * 39KB = 468KB > 384KB AGY cap), then finish end_turn
p1=read_msg()
with open(prompts_path,'a') as f: f.write(json.dumps(p1['params']['prompt'])+'\n')
h,_=post({{'jsonrpc':'2.0','id':1,'method':'initialize','params':{{'protocolVersion':'2025-11-25','capabilities':{{}},'clientInfo':{{'name':'fake','version':'1'}}}}}})
sid=h['mcp-session-id']
post({{'jsonrpc':'2.0','method':'notifications/initialized'}},sid)
for call_id in range(2, 14):
 _,b=post({{'jsonrpc':'2.0','id':call_id,'method':'tools/call','params':{{'name':'read','arguments':{{'path':'sample.rs'}}}}}},sid)
 assert json.loads(b)['result'].get('isError') is not True, b
print(json.dumps({{'jsonrpc':'2.0','method':'session/update','params':{{'sessionId':'s-agent','update':{{'sessionUpdate':'agent_message_chunk','content':{{'type':'text','text':'read completed'}}}}}}}}),flush=True)
print(json.dumps({{'jsonrpc':'2.0','id':p1['id'],'result':{{'stopReason':'end_turn'}}}}),flush=True)
# Turn 2: delta prompt on SAME process
p2=read_msg()
with open(prompts_path,'a') as f: f.write(json.dumps(p2['params']['prompt'])+'\n')
print(json.dumps({{'jsonrpc':'2.0','method':'session/update','params':{{'sessionId':'s-agent','update':{{'sessionUpdate':'agent_message_chunk','content':{{'type':'text','text':'remembered everything'}}}}}}}}),flush=True)
print(json.dumps({{'jsonrpc':'2.0','id':p2['id'],'result':{{'stopReason':'end_turn'}}}}),flush=True)
read_msg()
"#,
            spawns_path, prompts_path
        ),
    )
    .unwrap();
    let large_payload = "fn item() {}\n".repeat(3_000);
    assert!(large_payload.len() < crate::compaction::OFFLOAD_TOOL_OUTPUT_BYTES);
    assert!(large_payload.len() * 12 > mew_agy::transcript::MAX_REPLAY_TEXT);
    let provider = Arc::new(AgyFixtureProvider(mew_agy::provider::AgyProvider::new(
        mew_agy::provider::Config {
            executable: "/usr/bin/python3".into(),
            workspace_parent: directory.path().into(),
            environment: vec![],
            lifetime: std::time::Duration::from_secs(20),
        },
        AgyFixtureBoundary(script),
    )));
    std::fs::write(directory.path().join("sample.rs"), "fn main() {}\n").unwrap();
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        None,
        vec![Arc::new(BigReadTool {
            schema: serde_json::json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
            payload: large_payload.clone(),
        })],
        None,
    );
    agent.cwd = directory.path().to_path_buf();
    agent.workspace_roots = vec![directory.path().to_path_buf()];
    agent.set_permission_engine(Arc::new(mew_config::permissions::PermissionEngine::new(
        vec![],
    )));

    let mut rx = agent.run("inspect src/lib.rs".into());
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::PermissionRequest { tx, .. }
            | AgentEvent::WorkspacePermissionRequest { tx, .. } => {
                let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
            }
            AgentEvent::Error(msg) => panic!("unexpected turn 1 error: {msg}"),
            _ => {}
        }
    }

    let mut rx = agent.run("follow up question".into());
    let mut turn2_text = String::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::Error(msg) => panic!("unexpected turn 2 error: {msg}"),
            AgentEvent::Provider(ProviderEvent::PartDelta {
                field: "text",
                delta,
                ..
            }) => turn2_text.push_str(&delta),
            _ => {}
        }
    }
    assert_eq!(turn2_text, "remembered everything");
    assert_eq!(
        std::fs::read_to_string(&spawns_path)
            .unwrap()
            .lines()
            .count(),
        1,
        "Turn 2 must reuse the live AGY process"
    );
    let prompts: Vec<serde_json::Value> = std::fs::read_to_string(&prompts_path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[1][0]["text"], "follow up question");

    let messages = agent.messages.lock().await;
    let stored_tool_outputs: Vec<String> = messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|p| match p {
            Part::ToolCall(tc) if tc.tool_name == "read" => match &tc.state {
                ToolState::Completed(done) => Some(done.output.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(stored_tool_outputs.len(), 12);
    for stored in stored_tool_outputs {
        assert_eq!(
            stored, large_payload,
            "Turn 2 must not prune Turn 1's large tool outputs when reusing the live ACP session"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn agy_session_allows_readonly_spill_reads_without_prompt_while_blocking_writes_and_other_sessions(
) {
    let directory = tempfile::tempdir().unwrap();
    let app_data = tempfile::tempdir().unwrap();
    let active_spill = app_data
        .path()
        .join("brain/s-spill/.system_generated/steps/5/output.txt");
    let other_spill = app_data
        .path()
        .join("brain/other-session/.system_generated/steps/5/output.txt");
    std::fs::create_dir_all(active_spill.parent().unwrap()).unwrap();
    std::fs::create_dir_all(other_spill.parent().unwrap()).unwrap();

    let large_spill = (1..=450)
        .map(|i| format!("spill line {i:04} padding text to reach twenty kilobytes"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(large_spill.len() > 20_000);
    std::fs::write(&active_spill, &large_spill).unwrap();
    std::fs::write(&other_spill, "other session secret\n").unwrap();

    let script = directory.path().join("agy-spill.py");
    std::fs::write(
        &script,
        format!(
            r#"import sys,json,urllib.request
def read_msg():
 line=sys.stdin.readline()
 if not line: sys.exit(0)
 return json.loads(line)
for i,r in [(1,{{'protocolVersion':1}}),(2,{{}}),(3,{{'sessionId':'s-spill'}}),(4,{{}})]:
 m=read_msg()
 print(json.dumps({{'jsonrpc':'2.0','id':m['id'],'result':r}}),flush=True)
p1=read_msg()
with open('.agents/mcp_config.json') as f: url=json.load(f)['mcpServers']['mew']['serverUrl']
def post(body,sid=None):
 h={{'Content-Type':'application/json'}}
 if sid: h['mcp-session-id']=sid
 with urllib.request.urlopen(urllib.request.Request(url,data=json.dumps(body).encode(),headers=h)) as r: return r.headers,r.read()
h,_=post({{'jsonrpc':'2.0','id':1,'method':'initialize','params':{{'protocolVersion':'2025-11-25','capabilities':{{}},'clientInfo':{{'name':'fake','version':'1'}}}}}})
sid=h['mcp-session-id']
post({{'jsonrpc':'2.0','method':'notifications/initialized'}},sid)

_,b1=post({{'jsonrpc':'2.0','id':2,'method':'tools/call','params':{{'name':'read','arguments':{{'path':{active_spill:?}}}}}}},sid)
r1=json.loads(b1)['result']
assert r1.get('isError') is not True, r1
t1=r1['content'][0]['text']
assert len(t1.encode('utf-8')) <= 8000, len(t1)
assert 'offset=' in t1, t1

_,b2=post({{'jsonrpc':'2.0','id':3,'method':'tools/call','params':{{'name':'write','arguments':{{'path':{active_spill:?},'content':'overwritten'}}}}}},sid)
r2=json.loads(b2)['result']
assert r2.get('isError') is True, r2

_,b3=post({{'jsonrpc':'2.0','id':4,'method':'tools/call','params':{{'name':'read','arguments':{{'path':{other_spill:?}}}}}}},sid)
r3=json.loads(b3)['result']
assert r3.get('isError') is True, r3

print(json.dumps({{'jsonrpc':'2.0','method':'session/update','params':{{'sessionId':'s-spill','update':{{'sessionUpdate':'agent_message_chunk','content':{{'type':'text','text':'spill checks passed'}}}}}}}}),flush=True)
print(json.dumps({{'jsonrpc':'2.0','id':p1['id'],'result':{{'stopReason':'end_turn'}}}}),flush=True)
read_msg()
"#,
            active_spill = active_spill,
            other_spill = other_spill,
        ),
    )
    .unwrap();

    let provider = Arc::new(AgyFixtureProvider(mew_agy::provider::AgyProvider::new(
        mew_agy::provider::Config {
            executable: "/usr/bin/python3".into(),
            workspace_parent: directory.path().into(),
            environment: vec![("ANTIGRAVITY_APP_DATA_DIR".into(), app_data.path().into())],
            lifetime: std::time::Duration::from_secs(20),
        },
        AgyFixtureBoundary(script),
    )));
    let workspace = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut agent = Agent::new(
        provider,
        Arc::new(NopDispatcher),
        None,
        vec![
            Arc::new(mew_tools::tools::read::Read),
            Arc::new(mew_tools::tools::write::Write),
        ],
        None,
    );
    agent.cwd = workspace.clone();
    agent.workspace_roots = vec![workspace];
    agent.set_permission_engine(Arc::new(mew_config::permissions::PermissionEngine::new(
        vec![],
    )));

    let mut rx = agent.run("inspect spill output".into());
    let mut workspace_prompts = Vec::new();
    let mut final_text = String::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::WorkspacePermissionRequest { path, tx } => {
                workspace_prompts.push(path);
                let _ = tx.send(mew_hooks::PermissionDecision::Deny);
            }
            AgentEvent::PermissionRequest { tx, .. } => {
                let _ = tx.send(mew_hooks::PermissionDecision::AllowOnce);
            }
            AgentEvent::Provider(ProviderEvent::PartDelta {
                field: "text",
                delta,
                ..
            }) => final_text.push_str(&delta),
            AgentEvent::Error(msg) => panic!("unexpected agent error: {msg}"),
            _ => {}
        }
    }

    assert_eq!(final_text, "spill checks passed");
    assert_eq!(
        workspace_prompts,
        vec![
            active_spill.parent().unwrap().to_path_buf(),
            other_spill.parent().unwrap().to_path_buf(),
        ],
        "active spill read must not prompt, while write on active spill and read on other session must prompt"
    );
    assert_eq!(std::fs::read_to_string(&active_spill).unwrap(), large_spill);
}

#[tokio::test]
async fn context_window_overflow_falls_back_to_smaller_tail() {
    let provider = Arc::new(CapturingProvider::new(vec![FakeProvider::text_response(
        "ok",
    )]));
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 600;
    agent.keep_turns = 4;
    agent.compaction_summarize_with_llm = false;
    agent
        .load_messages(vec![
            context_message(Role::User, "old message ".repeat(100)),
            context_message(Role::Assistant, "old reply ".repeat(100)),
            context_message(Role::User, "recent question".into()),
            context_message(Role::Assistant, "recent bulky reply ".repeat(260)),
        ])
        .await;

    let mut events = agent.run("latest short prompt".into());
    let mut got_error = None;
    while let Some(ev) = events.recv().await {
        if let AgentEvent::Error(msg) = ev {
            got_error = Some(msg);
        }
    }

    assert!(
        got_error.is_none(),
        "expected compaction fallback to fit request, got error: {got_error:?}"
    );
    let captured = provider.captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert!(captured[0].messages.iter().any(|m| {
        m.parts
            .iter()
            .any(|p| matches!(p, Part::Text(t) if t.text == "latest short prompt"))
    }));
    assert!(!captured[0].messages.iter().any(|m| {
        m.parts
            .iter()
            .any(|p| matches!(p, Part::Text(t) if t.text.contains("recent bulky reply")))
    }));
}

#[tokio::test]
async fn reactive_context_overflow_compacts_and_retries_once() {
    struct OverflowOnceProvider {
        calls: StdMutex<Vec<Request>>,
        stream_error: bool,
    }

    #[async_trait]
    impl Provider for OverflowOnceProvider {
        fn name(&self) -> &str {
            "overflow-once"
        }

        async fn stream(&self, req: Request) -> Result<EventStream, ProviderError> {
            let mut calls = self.calls.lock().unwrap();
            let attempt = calls.len();
            calls.push(req);
            if attempt == 0 {
                if self.stream_error {
                    return Ok(Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                        mew_message::MessageError {
                            kind: mew_message::ErrorKind::ContextOverflow,
                            message: "prompt is too long".into(),
                        },
                    )])));
                }
                return Err(ProviderError::Classified {
                    kind: mew_message::ErrorKind::ContextOverflow,
                    message: "prompt is too long".into(),
                });
            }
            Ok(Box::pin(futures::stream::iter(
                FakeProvider::text_response("recovered"),
            )))
        }
    }

    for stream_error in [false, true] {
        let provider = Arc::new(OverflowOnceProvider {
            calls: StdMutex::new(Vec::new()),
            stream_error,
        });
        let mut agent = Agent::new(
            provider.clone(),
            Arc::new(NopDispatcher),
            None,
            vec![],
            None,
        );
        agent.context_window = 0;
        agent.keep_turns = 3;
        agent.compaction_summarize_with_llm = false;
        agent
            .load_messages(vec![
                context_message(Role::User, "old task".into()),
                context_message(Role::Assistant, "old reply ".repeat(40)),
                context_message(Role::User, "middle task".into()),
                context_message(Role::Assistant, "middle reply ".repeat(40)),
            ])
            .await;

        let mut events = agent.run("latest ask".into());
        let mut text = String::new();
        let mut errors = Vec::new();
        let mut saw_compacting = false;
        while let Some(ev) = events.recv().await {
            match ev {
                AgentEvent::Compacting { active: true, .. } => saw_compacting = true,
                AgentEvent::Provider(ProviderEvent::PartDelta {
                    field: "text",
                    delta,
                    ..
                }) => text.push_str(&delta),
                AgentEvent::Error(msg) => errors.push(msg),
                _ => {}
            }
        }

        assert!(
            errors.is_empty(),
            "stream_error={stream_error} unexpected errors: {errors:?}"
        );
        assert!(saw_compacting, "stream_error={stream_error}");
        assert_eq!(text, "recovered", "stream_error={stream_error}");
        let calls = provider.calls.lock().unwrap();
        assert_eq!(calls.len(), 2, "stream_error={stream_error}");
        assert!(!calls[1].messages.iter().any(|m| {
            m.parts
                .iter()
                .any(|p| matches!(p, Part::Text(t) if t.text.contains("middle reply")))
        }));
    }
}

#[tokio::test]
async fn reactive_context_overflow_without_compaction_room_reports_error() {
    struct AlwaysOverflowProvider {
        calls: StdMutex<usize>,
    }

    #[async_trait]
    impl Provider for AlwaysOverflowProvider {
        fn name(&self) -> &str {
            "always-overflow"
        }

        async fn stream(&self, _req: Request) -> Result<EventStream, ProviderError> {
            *self.calls.lock().unwrap() += 1;
            Err(ProviderError::Classified {
                kind: mew_message::ErrorKind::ContextOverflow,
                message: "prompt is too long".into(),
            })
        }
    }

    let provider = Arc::new(AlwaysOverflowProvider {
        calls: StdMutex::new(0),
    });
    let mut agent = Agent::new(
        provider.clone(),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    agent.context_window = 0;
    agent.compaction_summarize_with_llm = false;

    let mut events = agent.run("single huge message".into());
    let mut errors = Vec::new();
    while let Some(ev) = events.recv().await {
        if let AgentEvent::Error(msg) = ev {
            errors.push(msg);
        }
    }

    assert_eq!(*provider.calls.lock().unwrap(), 1);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("prompt is too long"), "{errors:?}");
}

#[tokio::test]
async fn manual_compact_falls_back_to_smaller_tail_when_over_budget() {
    let provider = Arc::new(FakeProvider::new(vec![]));
    let mut agent = Agent::new(provider, Arc::new(NopDispatcher), None, vec![], None);
    agent.context_window = 400;
    agent.keep_turns = 4;
    agent.compaction_summarize_with_llm = false;
    agent
        .load_messages(vec![
            context_message(Role::User, "old".into()),
            context_message(Role::Assistant, "bulky old ".repeat(200)),
            context_message(Role::User, "recent".into()),
        ])
        .await;

    let (removed, _) = agent
        .compact_context_with_instructions(None)
        .await
        .expect("manual compact should fall back to keep_count=1 when over budget");
    assert_eq!(removed, 2);
}

#[test]
fn default_compaction_threshold_leaves_headroom() {
    let agent = Agent::new(
        Arc::new(FakeProvider::new(vec![])),
        Arc::new(NopDispatcher),
        None,
        vec![],
        None,
    );
    assert!(agent.compaction_threshold <= 0.85);
}
