//! Integration test for the subprocess plugin runtime.
//!
//! Uses the sample-plugin example binary (cargo build --example sample-plugin).

use mew_hooks::{Dispatcher, PermissionDecision, ToolCall, ToolOutput};
use mew_hooks_runtime::SubprocessDispatcher;

mod common;
use common::{make_plugin_dir_with_binary, test_host};

#[tokio::test]
async fn test_plugin_lifecycle_and_hooks() {
    let dir = make_plugin_dir_with_binary();
    let dispatcher = SubprocessDispatcher::from_dirs(vec![dir.path().to_path_buf()], test_host())
        .await
        .expect("dispatcher creation");

    dispatcher.init(&test_host()).await;

    // Header mutation
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::HeaderName::from_static("content-type"),
        http::HeaderValue::from_static("application/json"),
    );
    let result = dispatcher.on_chat_headers(headers).await;
    let plugin_header = result.get("x-plugin");
    assert!(plugin_header.is_some(), "plugin should add x-plugin header");
    assert_eq!(plugin_header.unwrap().to_str().unwrap(), "sample-plugin");

    // Permission deny vs pass-through
    let bash_call = ToolCall {
        tool_name: "bash".to_string(),
        call_id: "call-1".to_string(),
        input: serde_json::json!({"command": "rm -rf /"}),
    };
    let decision = dispatcher
        .on_permission_ask(&bash_call, PermissionDecision::AllowOnce)
        .await;
    assert_eq!(
        decision,
        mew_hooks::HookOutcome::Proceed(PermissionDecision::Deny),
        "plugin should deny AllowOnce"
    );
    let decision2 = dispatcher
        .on_permission_ask(&bash_call, PermissionDecision::AllowSession)
        .await;
    assert_eq!(
        decision2,
        mew_hooks::HookOutcome::Proceed(PermissionDecision::AllowSession),
        "AllowSession should pass through"
    );

    // Secret redaction in tool output
    let read_call = ToolCall {
        tool_name: "read".to_string(),
        call_id: "call-2".to_string(),
        input: serde_json::json!({"path": "/tmp/config"}),
    };
    let output = ToolOutput {
        output: "api_key=SECRET, host=localhost".to_string(),
        error: String::new(),
        diff: None,
        metadata: None,
        file_delta: None,
        images: vec![],
    };
    let redacted = dispatcher.on_tool_execute_after(&read_call, output).await;
    assert!(
        !redacted.output.contains("SECRET"),
        "plugin should redact SECRET, got: {}",
        redacted.output
    );
    assert!(
        redacted.output.contains("***REDACTED***"),
        "plugin should replace SECRET with ***REDACTED***"
    );

    // Tool registration
    let tools = dispatcher.on_register_tools().await;
    assert_eq!(tools.len(), 1, "sample-plugin registers one tool");
    assert_eq!(tools[0].name, "sample-echo");
    assert!(!tools[0].description.is_empty());

    // System prompt transformation
    let prompt = dispatcher.on_system_prompt("hello world".into()).await;
    assert!(
        prompt.contains("[sample-plugin]"),
        "plugin should prepend its tag to system prompt, got: {prompt}"
    );

    // Fire-and-forget turn_end notification
    dispatcher.on_turn_end(&[]).await;

    // Slash command registration and execution
    let cmds = dispatcher.on_register_slash_commands().await;
    assert!(
        !cmds.is_empty(),
        "sample-plugin should register slash commands"
    );
    assert!(
        cmds.iter().any(|c| c.name == "/sample-plugin"),
        "should register /sample-plugin command"
    );
    let slash_result = dispatcher
        .execute_slash_command("/sample-plugin", "greet")
        .await;
    assert!(
        slash_result.is_some(),
        "slash command should return a result"
    );
    assert!(
        slash_result.unwrap().contains("sample-plugin"),
        "slash command result should include plugin name"
    );

    dispatcher.shutdown().await;
}

#[tokio::test]
async fn test_no_plugins_graceful() {
    let empty_dir = tempfile::tempdir().expect("tempdir");
    let dispatcher =
        SubprocessDispatcher::from_dirs(vec![empty_dir.path().to_path_buf()], test_host())
            .await
            .expect("dispatcher creation with empty dir");

    // Should not crash
    dispatcher.init(&test_host()).await;
    dispatcher.shutdown().await;
}
