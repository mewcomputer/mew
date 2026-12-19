//! Integration tests for plugin restart capability.
//!
//! Tests that crashed plugins are automatically restarted and that
//! hooks continue routing to the new process after restart.

use std::sync::Arc;
use std::time::Duration;

use mew_hooks_runtime::PluginSlot;

use crate::common::{self, make_plugin_dir_with_binary, test_host};

/// Wait for a slot to become healthy, polling with a timeout.
async fn wait_until_healthy(slot: &PluginSlot, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if slot.is_healthy() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plugins_launch_concurrently_from_separate_directories() {
    common::sample_plugin_path();
    let barrier = Arc::new(tokio::sync::Barrier::new(4));
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            let dir = tokio::task::spawn_blocking(make_plugin_dir_with_binary)
                .await
                .expect("prepare plugin");
            let slot = PluginSlot::spawn(
                mew_hooks_runtime::SpawnSpec::Path(dir.path().join("sample-plugin")),
                test_host(),
                Duration::from_secs(5),
            )
            .await
            .expect("spawn plugin");
            let response = slot.call("init", &serde_json::json!({})).await.unwrap();
            assert!(response.contains("ok"), "unexpected response: {response}");
            slot.shutdown().await;
        }));
    }
    for task in tasks {
        task.await.expect("plugin task");
    }
}

#[tokio::test]
async fn test_restart_after_external_restart_receives_hooks() {
    let dir = make_plugin_dir_with_binary();
    let path = dir.path().join("sample-plugin");
    let slot = PluginSlot::spawn(
        mew_hooks_runtime::SpawnSpec::Path(path),
        test_host(),
        Duration::from_secs(5),
    )
    .await
    .expect("spawn slot");

    assert!(slot.is_healthy(), "plugin should be healthy after spawn");

    let result = slot
        .call("init", &serde_json::json!({}))
        .await
        .expect("init call");
    assert!(
        result.contains("ok"),
        "plugin should respond to init, got: {}",
        result
    );

    let result = slot
        .call("on-system-prompt", &serde_json::json!({ "value": "hello" }))
        .await
        .expect("system-prompt call before restart");
    assert!(
        result.contains("[sample-plugin]"),
        "plugin should transform the prompt, got: {}",
        result
    );

    // Trigger an external restart (simulates mew ext dev file-watch restart).
    Arc::clone(&slot).restart();

    // Backoff is 1s for first attempt, so allow up to 15s total.
    assert!(
        wait_until_healthy(&slot, Duration::from_secs(15)).await,
        "plugin should be healthy again after restart"
    );

    let result = slot
        .call("init", &serde_json::json!({}))
        .await
        .expect("init call after restart");
    assert!(
        result.contains("ok"),
        "restarted plugin should respond to init, got: {}",
        result
    );

    let result = slot
        .call("on-system-prompt", &serde_json::json!({ "value": "world" }))
        .await
        .expect("system-prompt call after restart");
    assert!(
        result.contains("[sample-plugin]"),
        "restarted plugin should still transform the prompt, got: {}",
        result
    );

    slot.shutdown().await;
}
