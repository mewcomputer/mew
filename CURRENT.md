<!-- Entries before 2026-12-02 were trimmed from CURRENT.md; see git history. -->

# 2026-12-02: electron close to menu bar

closing the electron window or using `⌘W` now hides the retained window instead
of stopping the app. a template cat icon in the macos menu bar provides open
and quit actions; dock activation and launching the app again restore the same
window, renderer, drafts and browser guests. explicit quit still shuts down
app-owned processes and leaves independently managed daemons alone. repeated
quit requests now wait for asynchronous support shutdown rather than bypassing
it. the native app, remote-access opt-in, login items and service setup are
unchanged.

the packager includes the menu-bar module and 1x/2x template icons, with
missing-asset checks and real-bundle copy assertions. usage docs distinguish
closing from quitting and describe how to regenerate the icons.

verified all 43 electron tests with
`MEW_ELECTRON_NATIVE_APP_TESTS=1 MEW_ELECTRON_NATIVE_PACKAGE_TESTS=1 pnpm --filter @mew/electron test`.
the real electron lifecycle test covers close/reopen, retained renderer state,
menu actions, dock/relaunch activation, minimized-window restore and hidden
quit. the production entry-point smoke uses isolated config/data/cache/session
directories and a private daemon port, verifies support ipc and daemon
reachability while hidden, and confirms owned processes are reaped before
final exit even after repeated quit requests. real packaging and signature
verification passed. remote pairing and access from another device were not
exercised.

# 2026-12-03: built-in minimax token plan providers and m4/m3.1-flash effort support

added built-in `minimax-coding-plan` (`https://api.minimax.io/anthropic/v1`) and
`minimax-cn-coding-plan` (`https://api.minimax.cn/anthropic/v1`) providers using
the `anthropic` adapter shape with separate per-region credentials
(`MEW_CRED_MINIMAX_CODING_PLAN` / `MEW_CRED_MINIMAX_CN_CODING_PLAN`), matching
the `models.dev` provider ids for automatic catalog model discovery. wired both
into `resolve_provider` fallback order, `mew-prompts` `is_model_variant`
(`anthropic` and `minimax`), and provider/persona docs.

added `MiniMax-M4` and `MiniMax-M3.1-Flash` effort variants (`low`, `medium`,
`high`, `xhigh`, `max`, with no `none`/`off` since disabling thinking returns
http 400) emitting `output_config.effort` on anthropic-compatible endpoints,
while keeping `MiniMax-M3`'s thinking toggle intact. added `thinking_always_on`
metadata to `mew-catalog` and `mew_protocol::ModelInfo` (`mew-web-client` too):
the daemon (`apply_session_thinking`) and `mew run` reject explicit disable
requests (`""`/`"off"`/`"none"`) for always-on models, saved policies with
`thinking_variant: None` fall back to the default effort level on resume, and
the TUI, GPUI desktop, and web UI omit the `"Off"` option (and TUI dispatch
blocks `/thinking off`). updated `derive_effort_variants` to check per-model
shape overrides so `opencode-go/minimax-*` keeps `output_config.effort` while
openai-shaped endpoints (`opencode-zen/minimax-m3.1-flash-free`) receive
`reasoning_effort`. updated `mew-provider-anthropic`'s `thinking_mode_active`
to recognize `output_config.effort` and `adaptive` thinking so
`tool_choice: "any"` is dropped when thinking is active.

verified unit tests in `mew-config` (151 passed), `mew-catalog` (57 passed),
`mew-prompts` (67 passed), `mew-provider-anthropic` (18 passed), `mew-protocol`,
`mew-ui-model` (14 passed), `@mew/web-client` (`tsc --noEmit`), and `mew-web-ui`
(440 tests passed including `model-pill`), plus `cargo clippy --locked` (`-D
warnings`), `cargo check --locked -p mew -p mew-mobile-core`, `cargo fmt
--check` on all touched crates, and `just arch-check`. `mew`, `mew-tui`, and
`mew-client-core` test targets did not compile due to pre-existing `missing
field scratch` errors; `mew-desktop` tests did not compile on this machine due
to missing Xcode `MetalToolchain` and `CEF_PATH`.


# 2026-12-09 — Trim GPUI desktop, standalone `mew-web`, and low-value/redundant tests

Removed the GPUI desktop client and its exclusive dependencies: `apps/mew-desktop`, `native/cef-host`, `crates/mew-browser-host`, `crates/mew-ui-model`, `crates/mew-client-iroh`, `vendor/libghostty-vt-sys`, and the CEF/native desktop packaging scripts (`scripts/cef-runtime.sh`, `scripts/setup-ci-cef.sh`, `scripts/package-desktop-native.sh`, `scripts/package-desktop-release.sh`, `crates/mew/tests/desktop_packaging.rs`). Removed Zig, CEF SDK, Linux GUI/CEF apt deps, and the GPUI `desktop-build` job from `.github/workflows/{ci,nightly,release}.yml` and `Cargo.toml`.

Removed the standalone `mew-web` browser binary (`crates/mew-web-bridge/src/main.rs`, `tests/e2e.rs`, `tests/bin_e2e.rs`, `scripts/dev-web-watch.sh`, and `justfile` `dev-web`/`build-web`/`e2e` recipes), keeping `mew_web_bridge::{DesktopRelay, serve_assets}` and `tests/assets.rs` for the Electron host (`mew desktop-host`).

Converted heavy E2E/subprocess tests to faster in-process integration tests:
- `mew-daemon`: converted `tests/e2e.rs`, `tests/concurrency.rs`, and `tests/subagent_history.rs` to in-process `tokio::io::duplex` + `handle_connection` (keeping 1 Unix-socket smoke test); trimmed 5 duplicate TCP tests from `tests/tcp.rs`.
- `mew`: moved `desktop_host.rs` JSONL/theme checks, `tui_daemon_lifecycle.rs` `TMPDIR` checks, `run_output.rs`, and `theme_install.rs` (fixing the tautological install test) to in-process unit tests; removed the 11s/30s MCP sleep tests and reduced multi-signal subprocess loops to `SIGTERM`.
- `mew-hooks-runtime`, `mew-ext-broker`, `mew-agy`, `mew-mobile-core`, `mew-tui`: collapsed redundant subprocess/iroh/render loops and cached the C sandbox canary with `OnceLock`.

Deleted dead, grep-only, vacuous, and duplicate tests across Rust and JS/TS (`build_workflows.rs`, `dispatch_regression.rs`, `m0_spike.rs`, `mew-web-ui/e2e/chat.spec.ts`, static mascot/icon/sidebar/load-earlier UI tests, ~2.4k lines of derived-serde roundtrips in `mew-protocol`/`mew-message`, `mew-provider-fake` self-tests, embedded prompt/skill substring checks, stdlib-only tests, and 15 vacuous `Sensitivity::Dangerous` permission tests).

Verified: `just arch-check`, `cargo fmt --all -- --check`, `cargo clippy --all -- -D warnings`, `@mew/web-client` tests, `mew-web-ui` vitest (48 files / 395 tests), `@mew/electron` `test:unit` (36/36), `evals/tests` (14/14), `mew-daemon` converted suites (`e2e` 33/33 in 1.60s, `tcp` 2/2, `concurrency` 6/6, `subagent_history` 2/2), `mew` (`desktop_host` 7/7 in 4.24s, `tui_daemon_lifecycle` 6/6 in 0.42s), `mew-tui` (`help_flow` 4/4 in 0.73s), and all non-WIP workspace crates (`cargo test --locked --workspace` excluding the pre-existing `scratch`/`ArtifactMetadata` WIP compile errors in `mew-agent`, `mew-client-core`, `mew-tui` lib, `mew` bin, `mew-mobile-core` lib, and `mew-daemon` `iroh`, and pre-existing `mew-agy/tests/mcp.rs::pending_tool_outlives_old_fixed_timeout_and_can_be_cancelled`).


# 2026-12-09 — Fix remaining test compile errors and failures on `main`

Resolved all remaining compilation errors and test failures blocking `main`:
- Updated stale test and example initializers across `mew-client-core`, `mew-tui`, `mew-mobile-core`, `mew`, and `mew-daemon/tests/iroh.rs` (`scratch: false`, `steered: false`, `web_search: None`, `router: None`), fixed `mew-agent/src/python.rs` `execute_python` helper's 6-argument `execute_python_with_guard` call (`nested_artifacts`), and removed an unused `mut` in `mew-agent/src/runner.rs`.
- Changed `solarized-light`'s `chat.user.background` token in `crates/mew-tui/resources/theme_manifest.json` from `"@card"` to `"#f5efdc"` to meet the 4.5:1 WCAG contrast target, and regenerated theme outputs via `theme_codegen` (`theme_generated.rs`, `generated-themes.css`, `theme.tmTheme`, `ThemeGenerated.swift`).
- Fixed `crates/mew-agy/tests/mcp.rs::pending_tool_outlives_old_fixed_timeout_and_can_be_cancelled` by moving `tokio::time::pause()` after initial MCP tool-call setup so setup TCP I/O does not auto-advance tokio's paused clock past `McpServer`'s 15s `header_read_timeout`.
- Updated `crates/mew-agent/src/tests.rs::agy_fixture_provider` from the legacy stdin stream protocol to ACP JSON-RPC (`initialize`, `authenticate`, `session/new`, `session/set_model`, `session/prompt`, `session/update`) to match `mew-agy`.

Verified: `cargo test --locked --all` (isolated temp `MEW_*_DIR`), `just ci` (`@mew/web-client` build, `mew-web-ui` build, `cargo fmt --all -- --check`, `cargo clippy --locked --all -- -D warnings`, `just arch-check`, `just theme-codegen-check`, `cargo test --all`, `@mew/web-client` 64/64, `mew-web-ui` vitest 48 files / 395 tests, `@mew/electron` `test:unit` 36 passed / 1 env-gated skip, `evals/tests` 14/14, `site` build 40 pages), and `site/tests/*.test.mjs` (12/12) all exited 0.



# 2026-12-10 — Reduce dev/test debuginfo and consolidate integration test binaries

Added `[profile.dev]` (`debug = "line-tables-only"`) and `[profile.dev.package."*"]` (`debug = 0`) in `Cargo.toml` so external dependencies omit DWARF/unpacked `.rcgu.o` debuginfo while workspace crates retain file/line backtraces across `dev` and `test` builds.

Consolidated 45 top-level integration test files into 7 `tests/integration/main.rs` binaries:
- `mew-agy` (8 modules)
- `mew-client-core` (3 modules)
- `mew-daemon` (8 modules, including `#[cfg(feature = "iroh")] mod iroh;`)
- `mew-hooks-runtime` (2 modules + shared `common`)
- `mew-protocol` (2 modules)
- `mew-tui` (19 modules; updated `surfaces.rs` `include_str!` paths and `window_golden.rs` doc comment)
- `mew` (3 modules)

Verified: consolidated `--test integration` targets (`mew-client-core` 27/27, `mew-hooks-runtime` 4/4, `mew-protocol` 2/2, `mew-tui` 262/262, `mew` 13 passed / 1 ignored, `mew-agy` 89 passed / 5 ignored, `mew-daemon` 60/60), `cargo check --locked -p mew-daemon --features iroh --tests`, `cargo clippy --locked --all -- -D warnings`, `cargo clippy --locked` (`--tests` on all 7 modified crates, `-D warnings`), `cargo fmt --check`, and `arch-check` invariants all passed.

# 2026-12-19 — Share daemon registry/iroh dialer, add desktop multinode, and expand iOS parity

Extracted shared multinode primitives from `mew-mobile-core` into `mew-client-core`:
- Added `crates/mew-client-core/src/registry.rs` (`DaemonId`, `DaemonEntry`, `DaemonRegistry`).
- Added `crates/mew-client-core/src/iroh_client.rs` behind the new `iroh` feature (`MEW_ALPN`, `DialInfo`, `parse_dial_info`, `IrohStream`, `dial_iroh_ws`, `dial_iroh_remote`).
- Updated `mew-mobile-core` to delegate registry persistence and iroh pairing/dialing to `mew-client-core` while preserving its UniFFI API.

Added multinode support to the Electron desktop host and shared React UI:
- Extended `mew-web-bridge::DesktopRelay` with dynamic per-node routes (`DesktopRelayRoutes`, `UpstreamHandler`, `pump_ws`, `send_error_and_close`) keeping all routes on the same loopback listener and `Origin: mew://app` + random launch-prefix boundary.
- Updated `crates/mew/src/commands/desktop_host.rs` to keep the local daemon as `local`, load `desktop_daemons.json` via `mew_client_core::DaemonRegistry`, lazily bind a dedicated `desktop_iroh_key` endpoint, perform `RemoteHello` (clearing single-use pairing tokens after `RemoteReady`), and serve `list_nodes` / `add_node` / `rename_node` / `remove_node`.
- Updated `apps/mew-electron/policy.cjs` and `main.cjs` to allow node management IPC requests and WebSocket URLs matching the exact relay prefix.
- Added `mew-web-ui/src/lib/nodes.ts`, `mew-web-ui/src/components/machines-settings.tsx`, `MachineSwitcher` in `session-rail.tsx`, detach support in `bridgeClientToStore`, node switching in `src/lib/client.ts`, and disabled native browser registration for remote nodes in `browser-panel.tsx`.

Expanded `mew-mobile-core` and `mew-ios` parity:
- Wired session organization (`create_group`, `update_group`, `delete_group`, `assign_session_group`, `regenerate_title`, `GroupsUpdated`, `SessionMetaChanged`), tool/workspace state (`MessagePart.nested_calls`, `NestedToolStarted`/`Ended`, `FlaggedFilesUpdated`, `unflag_file`), and native PTY terminal (`terminal_open`, `terminal_input`, `terminal_resize`, `terminal_close`, `TerminalOpened`/`Output`/`Exited`/`Error`).
- Regenerated `mew-ios/MewMobileCore/Sources/MewMobileCore/mew_mobile_core.swift` from the host dylib.
- Updated `AppStore.swift`, `SessionRailView.swift` (group management sheet, group filter, context menu with Move to group & Regenerate title), `MessageItemView.swift` (nested tool call count & detail list), `ChatView.swift` (Terminal menu item, breadcrumb path bar & flagged files review/unflag section in `FileBrowserSheet`), added `TerminalSheetView.swift` (ANSI-stripped bounded output buffer + quick keys + command input), and updated `MockMobileCore.swift` and test initializers.

Verified in sandbox:
- `cargo test -p mew-client-core --features iroh` (57 unit + 27 integration passed)
- `cargo test --locked -p mew-client-core` (54 unit + 27 integration passed)
- `cargo test -p mew desktop_host` (3/3 unit passed; 4 loopback daemon integration tests failed with sandbox network block)
- `cargo test -p mew-mobile-core --lib` (37 pure unit tests passed including new event translation and extracted `parse_dial_info` tests; 35 endpoint-binding tests failed with sandbox `Failed to create netmon monitor`)
- `mew-web-ui` `tsc --noEmit` passed, `vite build` succeeded, `vitest run` passed (49/49 files, 396/396 tests, including `machines-settings.test.tsx`)
- `node --test apps/mew-electron/policy.test.cjs` (13/13 passed)
- `cargo fmt -p mew-client-core -p mew-web-bridge -p mew-mobile-core -p mew` clean

Not run in sandbox (requires network / non-sandboxed execution):
- `just ios-core` release XCFramework rebuild (missing cached `kqueue-sys` for `aarch64-apple-ios-sim` offline) and `just ios-test` (`xcodebuild` against the updated XCFramework).
- `mew-web-bridge` loopback TCP relay tests, `mew` loopback daemon integration tests, `mew-mobile-core` iroh endpoint tests, and `apps/mew-electron/menu-bar.test.cjs`.

### Follow-up verification & fixes (2026-12-19)
- Fixed `ChatView.swift` Files menu button to pass `initialBrowserPath() ?? ""` so scratch/default-cwd sessions open the file browser.
- Hydrated `groupsByDaemon` and `flaggedFilesBySession` in `AppStore.applySnapshot`, and cleared `liveNestedCalls` on session switch.
- Fixed UniFFI `Vec<u8>` mapping in `AppStore.swift`, `TerminalSheetView.swift`, `MockMobileCore.swift`, and `MultinodeParityTests` (`Data` instead of `[UInt8]`).
- Replaced `@EnvironmentObject private var store: AppStore` inside `ToolCallRow` with a plain `liveNestedCalls` prop passed from `ChatView` through `MessageItemView`/`WorkGroupRow` (fixing a crash in standalone `MessageItemView` tests that have no `AppStore` ancestor).
- Added `MultinodeParityTests` (iOS) and node IPC/relay-prefix assertions in `apps/mew-electron/policy.test.cjs`.
- Verified outside sandbox:
  - `cargo --config 'build.rustc-wrapper=""' test -p mew-web-bridge desktop` (2/2 passed)
  - `cargo --config 'build.rustc-wrapper=""' test -p mew --test integration desktop_host` (7/7 passed)
  - `cargo --config 'build.rustc-wrapper=""' test -p mew-mobile-core --lib` (72/72 passed)
  - `just ios-core` succeeded (device + simulator staticlibs, host dylib, Swift bindings, `mew_mobile_core.xcframework`)
  - Xcode 26.4 `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' test` (`** TEST SUCCEEDED **`, 167/167 passed, 0 failures)
  - `node --test apps/mew-electron/policy.test.cjs` (13/13 passed)
- Note: Xcode 27.3 fails to compile pinned upstream `SwiftStreamingMarkdown` (`'Document' is ambiguous for type lookup`); Xcode 26.4 builds and passes cleanly. `cargo clippy` still hits `sccache` EPERM in this environment.

### SwiftStreamingMarkdown upstream merge & Xcode 27.3 fix (2026-12-20)
- Merged `microsoft/SwiftStreamingMarkdown` `main` into `espeon/SwiftStreamingMarkdown` branch `fix/remove-equatable-macro` (bringing in upstream's `Markdown.Document` fix `21893c1`), kept `@Equatable` removed in `Package.swift`, dropped `equatable` from `Package.resolved`, and pushed `986825dfd9bc6350a644cd09359671eeeeefc49b`.
- Updated `mew-ios/mew.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved` to `986825dfd9bc6350a644cd09359671eeeeefc49b` and synced `mew-ios/project.yml` to the fork URL and branch.
- Verified Xcode 27.3 `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' test` (`** TEST SUCCEEDED **`, 167/167 passed, 0 failures).

### Inline images, videos, downloadable archives, and media links on iOS (2026-12-20)
- Added additive `ClientMessage::ReadFileBytes` / `ServerMessage::FileBytes` in `mew-protocol`, allowed in `RemoteScope::Observe` and `Control`, and implemented `mew-daemon::files::handle_read_file_bytes` (workspace-scoped, 25 MiB cap) reusing a shared `mime_type_for_path` helper (adding video, audio, heic/avif, zip/tar/gz/tgz, and pdf MIME types) in `crates/mew-daemon/src/attachments.rs`.
- Exposed `CoreEvent::FileBytesLoaded`, `MobileCore::read_file_bytes`, and `MessagePart.file_url` in `mew-mobile-core`.
- Added `mew-ios/mew/MediaPreviewView.swift` (`MediaKind`, `MediaTempStorage`, `MarkdownMediaExtractor`, `InlineMediaCard` with inline `UIImage` + fullscreen sheet, inline `AVKit.VideoPlayer`, and `ShareLink` download/save cards for zips/archives/PDFs/binaries, backed by `AppStore.mediaCache` and supporting both workspace paths and `/artifacts/...`).
- Extended `FileDirective.markdown(_:)` in `mew-ios/mew/MewMarkdownTheme.swift` to rewrite local media/archive markdown links and images (`[demo.mp4](demo.mp4)`, `![shot](shot.png)`, `[bundle](out.zip)`) into tappable `mew-file://open?path=...` pills while leaving external URLs intact.
- Wired `InlineMediaCard` into `MessageItemView` (inline below assistant markdown + `Part::File` attachments) and `ChatView`'s `FilePreviewSheet` (routing non-text paths away from UTF-8 text preview).
- Added `testMediaClassificationExtractionAndLinkRewriting` in `AppStoreEventHandlingTests.swift`.
- Verified:
  - `cargo --config 'build.rustc-wrapper=""' test -p mew-daemon files` (4 unit + 3 integration passed)
  - `cargo --config 'build.rustc-wrapper=""' test -p mew-mobile-core --lib` (72/72 passed)
  - `just ios-core` succeeded
  - Xcode 27.3 `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' test` (`** TEST SUCCEEDED **`, 168/168 passed, 0 failures)

### Session manifest bloat and streaming turn index (2026-12-20)
- Added `compact_manifest` in `crates/mew-agent/src/manifest.rs` to drop nested `history` segment children while preserving top-level totals/scaled counts and non-history segments (`scaffold`, `context`, `skills`, `tools`). Applied it before `append_message` in `events.rs` (`MessageEnd`/`Error`), `turn.rs` (abort), and `agent.rs::load_messages` so new turns stay O(1) per turn and legacy sessions shrink immediately on reload.
- Added `clone_without_manifest` / `clone_messages_without_manifests` in `crates/mew-agent/src/turn.rs`: `on_turn_end` now clones messages without `manifest` (avoiding cross-worker manifest cloning and serialization in hook dispatchers), and `update_assistant_message` omits `manifest` from tool-state revision lines so tool-using turns do not write it twice.
- Added `mew_session::preserve_manifest` and used it in `decode_messages` and `HistoryIndex::load`. Tracked `manifest_span` on `HistoryIndex::Record` and added `HistorySnapshot::page_with_manifests` so Web/TUI pages restore manifests from the earlier revision on demand while Mobile/Desktop skip the extra read.
- Rewrote `mew_session::read_turn_index` to stream line-by-line with `BufReader` into a minimal `SummaryMessage` struct (plain struct so serde skips manifests, tool payloads, and file URLs without buffering them), keeping only truncated snippet text per message ID while still ignoring torn trailing records and erroring on malformed complete lines.
- Verified (sandboxed with `RUSTC_WRAPPER=""`):
  - `cargo test --locked -p mew-session --lib` (25/25 passed)
  - `cargo test --locked -p mew-agent --lib` (349 passed; 17 failed solely from nested `sandbox-exec`/signal/AGY EPERM inside the sandbox)
  - `cargo test --locked -p mew-daemon --lib history` (10 passed; 1 failed from loopback `connect` EPERM inside the sandbox)
  - `cargo clippy --locked -p mew-session -p mew-agent -p mew-daemon --lib -- -D warnings` (passed)
  - Note: `cargo clippy --all-targets` fails on two pre-existing `cloned_ref_to_slice_refs` lints in untouched `crates/mew-session/tests/roundtrip.rs`.

### Additional daemon memory reductions (2026-12-20)
- Added `has_eligible_slot` guards in `crates/mew-hooks-runtime/src/runtime.rs` and `crates/mew-ext-broker/src/broker.rs` before serializing `messages` in `on_turn_end`, `on_pre_model_turn`, `on_pre_compaction`, and `on_post_compaction`, avoiding full-history JSON allocations when no healthy plugin/extension subscribes.
- Exported `mew_agent::is_context_cleared_marker` and `mew_agent::manifest::compact_manifest`. Updated `HistoryIndex::load` in `crates/mew-daemon/src/history.rs` to compact manifests and discard messages strictly before the latest clear or compaction boundary while retaining all disk byte offsets in `index.rows`.
- Replaced `serde_json::to_vec(message)?.len()` in `HistorySnapshot::page_with_manifests` with a zero-allocation `ByteCount` writer.
- Added unit tests `load_trims_pre_compaction_messages_and_compacts_manifests` and `byte_count_matches_serialized_len` in `crates/mew-daemon/src/history.rs`.
- Verified (sandboxed with `RUSTC_WRAPPER=""`):
  - `cargo test --locked -p mew-ext-broker --lib` (72/72 passed)
  - `cargo test --locked -p mew-hooks-runtime --lib` (0 unit tests; compiled cleanly)
  - `cargo test --locked -p mew-daemon --lib history` (12 passed; 1 failed from loopback `connect` EPERM inside the sandbox)
  - `cargo clippy --locked -p mew-hooks-runtime -p mew-ext-broker -p mew-agent -p mew-daemon --lib -- -D warnings` (passed)

### Linux jemalloc allocator (2026-12-20)
- Added `tikv-jemallocator = "0.6"` under `[target.'cfg(target_os = "linux")'.dependencies]` in `crates/mew/Cargo.toml` and registered `#[global_allocator]` under `#[cfg(target_os = "linux")]` in `crates/mew/src/main.rs` so the Linux `mew` daemon replaces glibc `ptmalloc2` without changing macOS/desktop builds.
- Resolved and fetched `tikv-jemallocator 0.6.1` / `tikv-jemalloc-sys 0.6.1+5.3.0-1-ge13ca993e8ccb9ba9847cc330696e02839f328f7` into `Cargo.lock` (`cargo fetch` also deduplicated pre-existing `windows-*`, `syn`, and `getrandom` entries already in the lockfile).
- Verified `cargo check --locked -p mew --bins` and `cargo fmt -- --check crates/mew/src/main.rs` passed on macOS. Full Linux compile/link of `tikv-jemalloc-sys` still needs to be run on Linux (note: `tikv-jemalloc-sys` requires `cc`/`make` and a C toolchain when building on Linux).

### Include nightly version and git hash in `mew --version` (2026-12-20)
- Updated `crates/mew/build.rs` to compute `MEW_DISPLAY_VERSION` from optional `MEW_BUILD_VERSION` (falling back to `CARGO_PKG_VERSION`) plus `MEW_GIT_HASH` when available, with `cargo:rerun-if-env-changed=MEW_BUILD_VERSION`.
- Added `version::display()` in `crates/mew/src/version.rs`, switched `Cli` in `crates/mew/src/cli.rs` to use it, and passed `MEW_BUILD_VERSION="${BASE_VERSION}-pre.${DATE}.${{ github.run_number }}"` in `.github/workflows/nightly.yml`.
- Verified `cargo test --locked -p mew --bin mew cli_version_matches_build_display_version` (1/1 passed), `MEW_BUILD_VERSION=0.2.0-pre.20261220.42 cargo run --locked -p mew -- --version` (`mew 0.2.0-pre.20261220.42 (21ad851-dirty)`), and `cargo fmt -- --check crates/mew/build.rs crates/mew/src/version.rs crates/mew/src/cli.rs`.

### Docker jemalloc profiling & `mew-catalog` DOM removal (2026-12-20)
- Added optional `jemalloc-prof = ["tikv-jemallocator/profiling"]` feature to `crates/mew/Cargo.toml` for Linux `jeprof` heap profiling.
- Profiled a cold Linux daemon (`linux/aarch64` in Docker, `rust:bookworm`) with `--features jemalloc-prof`:
  - `--fake-provider --remote` (skips `load_catalog`): `VmRSS 38.3 MB`, `RssAnon 12.8 MB`, `RssFile 25.6 MB`.
  - `--remote` (loads 7.0 MB `models.dev/api.json`): `VmRSS 156.8 MB`, `RssAnon 125.1 MB`, `RssFile 31.7 MB` (+112.3 MB `RssAnon` from `load_catalog` alone).
- Replaced `mew-catalog`'s double parse (`Payload` + full `serde_json::Value` DOM tree) in `crates/mew-catalog/src/lib.rs` with typed `ModelsDevProvider`/`ModelsDevModel` serde structs so unused fields are skipped without allocation.
- Re-profiled live `--remote` against the real 7.0 MB `models.dev/api.json` in Docker (no parse errors/warnings):
  - `VmRSS 81.7–83.7 MB`, `RssAnon 52.4–54.1 MB` (**-71 to -73 MB `RssAnon`**, -57%).
  - `jeprof --inuse_space` showed 13.4 MB live (remaining ~40 MB is mostly `reqwest`/TLS + jemalloc dirty pages at t=6s before the 10s decay window, plus `Catalog` cloning every `Model` into both `models` and `providers`).
- Verified `cargo test --locked -p mew-catalog --lib` (54/54 passed) and `cargo clippy --locked -p mew-catalog --lib -- -D warnings`.

### Provider-filtered catalog loading and lazy HTTP client (2026-12-20)
- Added `mew_catalog::load_filtered` / `parse_filtered` in `crates/mew-catalog/src/lib.rs` using `DeserializeSeed` + `serde::de::IgnoredAny` so unconfigured `models.dev` providers are skipped without allocating, while optional `keep_model_id` fallbacks preserve base metadata for `cfg.models` entries.
- Made `reqwest::Client::new()` lazy inside `load_filtered` so fresh cache hits do not initialize HTTP/TLS state.
- Wired `load_catalog` in `crates/mew/src/setup/providers.rs` to filter by `cfg.providers` (via `catalog_provider_matches`) plus `cfg.models` IDs.
- Added `parse_filtered_skips_unconfigured_providers_and_keeps_custom_fallback` in `crates/mew-catalog/src/lib.rs`.
- Re-measured in Docker (`linux/aarch64`, `--features jemalloc-prof`, live 7.0 MB `models.dev/api.json`, 0 sessions):
  - Cold HTTP fetch: `VmRSS 78.0 MB`, `RssAnon 46.5 MB`, `jeprof --inuse_space 1.7 MB` (down from 13.4 MB live).
  - Cached restart: `VmRSS 46.9 MB`, `RssAnon 20.6 MB`, `jeprof --inuse_space 1.9 MB` (down from `VmRSS 156.8 MB` / `RssAnon 125.1 MB`).
- Verified `cargo test --locked -p mew-catalog --lib` (55/55 passed), `cargo clippy --locked -p mew-catalog --lib -- -D warnings`, `cargo check --locked -p mew --bins`, and `cargo fmt -- --check crates/mew-catalog/src/lib.rs crates/mew/src/setup/providers.rs`.

### Buffered blocking transcript scan for session attach (2026-12-20)
- Moved `HistoryIndex::load` and `HistoryIndex::refresh` in `crates/mew-daemon/src/history.rs` onto a single `tokio::task::spawn_blocking` running `scan_sync` with a 256 KB `std::io::BufReader` and `serde_json::from_slice` (avoiding ~15,000 8 KB `tokio::fs::File` `spawn_blocking` round-trips and extra UTF-8 validation on complete lines for large transcripts).
- Verified (sandboxed with `RUSTC_WRAPPER=""`):
  - `cargo test --locked -p mew-daemon --lib history` (12 passed; 1 failed from loopback `connect` EPERM inside the sandbox)
  - `cargo clippy --locked -p mew-daemon --lib -- -D warnings` (passed)
  - `cargo fmt -- --check crates/mew-daemon/src/history.rs` (passed)

### Multi-session memory cuts: shared watcher, `raw_input`, tools manifest, lazy catalog HTTP (2026-12-20)
- Shared `watch_workspace` per canonical workspace root via `SessionManager::subscribe_workspace_watch` / `WorkspaceWatchGuard` in `crates/mew-daemon/src/session.rs` and `crates/mew-daemon/src/lib.rs`, raised poll interval from 1s to 3s (skipping missed ticks), and additionally skipped `.next`, `dist`, `build`, `__pycache__`, and `.cache`. Deduplicates broadcasts per session and cleans up the poller when the last subscriber drops.
- Cleared and shrank `ToolCallPart::raw_input` after successful parsing into `state.input` in `crates/mew-agent/src/events.rs` (preserving it on parse error) and updated `test_reconcile_tool_call_input_parses_streamed_arguments`.
- Extended `mew_agent::manifest::compact_manifest` to drop nested `SegmentKind::Tools` children alongside `SegmentKind::Message`, preserving top-level totals/scaled counts.
- Made `reqwest::Client::new()` lazy in `mew_catalog::load_umans` and `load_codex` so fresh cache hits skip HTTP/TLS allocation.
- Left provider-wide `reqwest::Client` sharing and `tiktoken` removal deferred for now (noting `tiktoken` is only used for `manifest.rs` estimates and still has 6 calibration tests).
- Verified (sandboxed with `RUSTC_WRAPPER=""`):
  - `cargo test --locked -p mew-catalog --lib` (55/55 passed)
  - `cargo test --locked -p mew-agent --lib -- compact_manifest raw_input reconcile_tool_call_input` (4/4 passed)
  - `cargo test --locked -p mew-daemon --lib workspace_watch` (1/1 passed)
  - `cargo clippy --locked -p mew-catalog -p mew-agent -p mew-daemon --lib -- -D warnings` (passed)
  - `cargo fmt` clean on all modified files.

### Fix hidden artifacts in iOS folded work rows (2026-12-20)
- Updated `ConversationItem.grouped` in `mew-ios/mew/ConversationActivity.swift` to lift `.artifact` parts out of the folded `workSlice` to the front of the trailing response row (matching `mew-web-ui/src/lib/turns.ts`). Previously, any later `.reasoning` or `.toolCall` part in the same turn pulled the artifact into `workSlice`, where `WorkGroupRow` silently ignored `.artifact` parts even when expanded.
- Added `testArtifactsBeforeLaterReasoningOrToolsLiftIntoResponseRow` in `mew-ios/mewTests/ConversationActivityTests.swift`.
- Verified:
  - `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=26.4' -only-testing:mewTests/ConversationActivityTests test` (failed before fix on all 4 assertions)
  - `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=26.4' -only-testing:mewTests test` (169/169 passed)

### Compaction fallback, reactive overflow retry, and iOS slash commands (2026-12-21)
- Classified HTTP `413` and context-overflow `400` bodies as `ErrorKind::ContextOverflow` in `crates/mew-provider/src/lib.rs` (`classify_error` / `is_context_overflow_body`).
- Lowered default `Agent::compaction_threshold` from `0.95` to `0.85` in `crates/mew-agent/src/agent.rs` so long turns compact earlier with more headroom.
- In `crates/mew-agent/src/turn.rs`:
  - Allowed `fallback_start` (`keep_count = 1`) for `context_window` overflow (not just `replay_over`) in `fit_request_context_with_options`, `finish_fit_compaction`, and `compact_context_with_instructions`.
  - Extracted `request_tool_defs` so manual `/compact` includes active tool definitions and `default_max_output_tokens` when sizing the request.
  - Added single reactive compaction + retry in `turn_loop` when a provider returns `ErrorKind::ContextOverflow` (from `stream()` error or `ProviderEvent::Error` before any streamed assistant content), forcing `fallback_start` and returning the provider error if compaction removes 0 messages.
- Updated `hooks_tests::request_budget_counts_a_hook_revision_of_a_previously_seen_message` to assert compaction runs and drops the oversized hook-revised message instead of relying on `keep_turns = 4` to skip compaction. Added unit tests in `mew-provider` and `mew-agent` for overflow classification, `context_window` tail fallback, manual `/compact` fallback, reactive overflow retry (both error paths and no-room fallback), and default compaction threshold.
- On iOS (`mew-ios/mew/AppStore.swift`, `mew-ios/mew/ChatView.swift`):
  - Added `AppStore.canSendSlashCommand` (reused by `canEnqueuePrompt`) and switched `sendSlashCommand` to use it so slash commands work while a turn is running.
  - Moved the `/` check in `ChatView.send()` before the `isStreaming || hasPendingSubmission` enqueue branch so `/compact` and other commands are not queued as plain prompts when busy.
  - Added a `/` command popover in `ChatBar` (sharing `suggestionPopover` with `@` mentions) listing the daemon-handled commands: `/compact`, `/clear`, `/goal`, and `/wiki`.
- Verified:
  - `cargo --config 'build.rustc-wrapper=""' test --locked -p mew-provider` (12/12 passed)
  - Targeted `mew-agent` tests passed (`context_window_overflow_falls_back_to_smaller_tail`, `reactive_context_overflow_*`, `manual_compact_falls_back_to_smaller_tail_when_over_budget`, `default_compaction_threshold_leaves_headroom`, `request_budget_counts_a_hook_revision_of_a_previously_seen_message`); full sandboxed `mew-agent` suite ran 351 passed / 20 failed (17 sandbox/AGY/python-worker failures in the sandbox plus the 3 tests updated and re-verified above).
  - `RUSTC_WRAPPER="" cargo clippy --locked -p mew-provider -p mew-agent -- -D warnings` (passed)
  - `cargo fmt -- crates/mew-agent/src/turn.rs` (other modified Rust files already passed `cargo fmt -- --check`)
  - `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=26.4' -only-testing:mewTests test` (169/169 passed)

### Fix iOS artifact crash by restoring `@MainActor` on `AppStore` (2026-12-21)
- Pulled 4 crash logs from the connected iPhone (`Retired/mew-2026-12-21-{030617,030622,121700,121702}.ips`). All 4 crashed inside `AppStore.readArtifactFile` (`withCheckedThrowingContinuationNonisolatedNonsending` → `Dictionary._Variant.setValue(_:forKey:)`) from concurrent unsynchronized mutation of `pendingArtifactRequests`.
- Root cause: `@MainActor` in `mew-ios/mew/AppStore.swift` was accidentally attached to `enum FilePreviewState` instead of `final class AppStore: ObservableObject` after `FilePreviewState` and `StagedAttachment` were inserted between the attribute and `AppStore` in `70756e9`. As a result, `readArtifactFile`, `readMediaFile`, and `initializeCore` ran off the main actor.
- Moved `@MainActor` back onto `final class AppStore: ObservableObject` (also fixing the same race on `pendingFileByteRequests` and off-main-thread `@Published` updates in `initializeCore`).
- Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=26.4' -only-testing:mewTests test` (169/169 passed).

### Phase 1 & Phase 2 refactor on `natb-c/daemon-security-refactor` (2026-12-21)
- Phase 1 (`fb277e5`):
  - Moved `Sensitivity` and `SearchProvider` into `crates/mew-hooks` (re-exported from `mew-tools`) to drop `mew-tools` from `mew-config/Cargo.toml`.
  - Moved `TurnSummary`, `TURN_SUMMARY_TEXT_LIMIT`, `SessionPolicy`, `SessionUsage`, and `ChangeStats` into `crates/mew-message/src/session_types.rs` (re-exported from `mew-session` with `read_policy`/`write_policy`) and dropped `mew-session` + unused `mew-ext-broker` from `mew-protocol/Cargo.toml`.
  - Passed `session_dir: PathBuf` into `mew_web_bridge::serve_assets` and dropped `mew-session` from `mew-web-bridge/Cargo.toml`; moved `mew-provider-fake` to `[dev-dependencies]` in `mew-daemon/Cargo.toml`.
  - Removed orphaned `crates/mew-provider-router`, `mew-web-ui-legacy`, and `prototypes/browser-composition` (left `jianghu/` untouched); reverted `mew-web-client/package.json` `"ws"` removal to preserve `pnpm-lock.yaml` offline.
  - Extracted `scripts/arch-check.sh` (used by `justfile` and `.github/workflows/ci.yml`), added `theme_codegen -- --check` to CI, and synced `AGENTS.md`, `CLAUDE.md`, and stale `LocalTarget` comments.
- Phase 2A (`5dc7ac8`):
  - Removed `dotenvy::dotenv().ok()` from `crates/mew/src/main.rs` and dropped `dotenvy` from `Cargo.toml`/`crates/mew/Cargo.toml`/`Cargo.lock`; updated `AGENTS.md` and `docs/getting-started/configuration.md`.
  - Added `mew_session::validate_session_id` and enforced it across `Meta::read/write/update`, `read_policy/write_policy`, `Reader::load_from/has_prompt_receipt`, `Writer::open_at_with_meta/open_subagent_at`, and `SessionManager::session_cwd`.
  - Verified `canonical_root` and `canonical_blobs` stay inside `canonical_session_dir` in both `crates/mew-daemon/src/attachments.rs` and `crates/mew-web-bridge/src/lib.rs`.
  - Added `canonicalize_with_ancestor`, async `is_within_workspace` (`.lock().await`), `AllowOnce` no-cache fix, and `edit_hashline` patch path extraction (including `MV` dest + fail-closed header fallback) in `crates/mew-agent/src/{workspace,tools}.rs`.
  - Hardened `mew-context` (`expand_includes` canonicalization + 1 MiB cap + `</context>` escape), `mew-subagents` (`resolve_output_schema` canonicalization + 256 KiB cap), and `mew-agent/src/mentions.rs` (parse from original `text`, canonical cwd confinement, 1 MiB cap).
- Phase 2B (`5cf5747`):
  - Added `crates/mew-protocol/src/local_auth.rs` (`constant_time_eq`, `generate_hex_token_256` via `/dev/urandom`, `local_tcp_token_path`, `read_local_tcp_token`, `loopback_port`, `write_private_file` creating `0o600` before write).
  - Enforced `0o600` Unix socket permissions + `peer_cred()` UID check, loopback TCP `0o600` bearer token auth (`401` missing/wrong, `403` `Origin`), constant-time token checks, 10s `accept_async` and `RemoteHello` timeouts, immediate close + per-peer rate limiting on rejected `RemoteHello`, `Guide` in `Control`, and no `AllowSession` in `Collaborate`.
  - Updated loopback TCP clients (`mew-desktop-supervisor`, `mew-web-bridge::DesktopRelay::bind_with_token`, `desktop_host.rs`, `DaemonClient::connect`, `mew-client-local`) to send the bearer token.
  - Switched `remote.rs`, `iroh_transport.rs`, `mew-provider/src/auth.rs`, and `mew-client-core/src/registry.rs` to atomic `0o600`-on-create writes; upgraded pairing tokens to 256-bit CSPRNG hex; avoided saving `remote.json` on invalid probes when no pairings expired; blocked dot-directory targets under `HOME` in `files.rs`.
  - Hardened `mew-web-bridge`: removed wildcard CORS from `/artifacts/*` and `/artifact-runtime/*`, enforced loopback `Host` (`403`), added 5s header read timeout, 10s write timeout, 64-conn semaphore, and 1 MiB `manifest.json` cap.
- Phase 2C:
  - `crates/mew-config/src/permissions.rs`: normalized lexical paths, expanded secret-file guard to `read`/`write`/`edit_str_replace`/`edit_hashline`/`grep`/`glob`, moved `Deny` (including `program_matches_rule`) before `has_opaque`, passed `tool_name` and added `Ask` rules in `check_compound_bash`, honored `command_prefix`/`path_glob` in `program_matches_rule` and `command_program`/`command_subcommand` in `matches`.
  - `crates/mew-agent/src/{agent,tools}.rs`: validated `shell_background`/`shell_monitor` `cwd` against workspace and passed `&cwd` to permission check, re-ran `resolve_permission_decision` after `on_tool_execute_before` when input changes, replaced unredacted tool input/output logs at `info` with byte counts, redacted background shell job output lines, and stripped sensitive env vars.
  - `crates/mew-tools` and `crates/mew-mcp`: added `strip_sensitive_env` (`MEW_CRED_*`, `MEW_DAEMON_TOKEN`) across `bash`, `shell_session`, `agent-browser`, and stdio MCP; redacted streaming `OutputChunk` lines; matched `glob` secret globs against `cwd`-relative paths; validated browser `target_id`, set `0o600` on screenshot temp files, and disabled proxy/redirects in `cdp_get`.
  - `crates/mew-tools/src/tools/web_fetch.rs` and `crates/mew-provider/src/lib.rs`: blocked loopback/private/link-local/ULA/unspecified/CGNAT IPs + `localhost` on initial and redirected hops (`Policy::none()`), with streaming byte caps (2 MiB web_fetch, 20 MiB remote images). Left `antigravity.isolated = false` default untouched.
- Verified:
  - `cargo --config 'build.rustc-wrapper=""' fmt --all -- --check` (passed)
  - `RUSTC_WRAPPER="" RUSTC_WORKSPACE_WRAPPER="" cargo clippy --offline --locked --all -- -D warnings` (passed)
  - `bash scripts/arch-check.sh` and `theme_codegen -- --check` (passed)
  - Unit/integration tests (isolated temp `MEW_*_DIR`): `mew-config` 115/115, `mew-protocol` 43/43, `mew-session` 26/26, `mew-context` 28/28, `mew-subagents` 15/15, `mew-provider` passed, `mew-agent` security/hook tests 32/32, `mew-daemon` attachments 2/2, `mew-web-bridge` lib 6/6 + assets 7/7 (via loopback access), `mew-daemon --test integration -- tcp todo_edits` 6/6 (via loopback access), `mew-tools` 136/136 non-sandbox + 11/11 loopback/process-group (1 ignored), `mew-mcp` 48/48 (3 live ignored).
  - Note: `@mew/web-client` JS scripts were not re-run in this sandbox due to `pnpm` `spawn EPERM` (no JS files changed after reverting `package.json`).

### Phase 3 & Phase 4 refactor on `natb-c/daemon-security-refactor` (2026-12-21)
- Phase 3 (`4874b0b`):
  - `crates/mew-daemon/src/remote.rs`: replaced `create_new` lockfile retry loop with OS `flock` (`file.lock()`, keeping inode intact) and added metadata-stamp caching (`CachedRemoteState`) so `refresh_from_disk`, `read_state`, and `authorize_device` skip locking/parsing when unchanged.
  - `crates/mew-daemon/src/{outbox,session,lib}.rs`: switched `ClientFrame.json` from `String` to `Arc<str>`, added `send_encoded` charging `json.len()` instead of capacity, and encoded `Session::broadcast` frames once per broadcast.
  - `crates/mew-daemon/src/files.rs`: opened `handle_read_file_bytes` with `O_NONBLOCK` on Unix, checked metadata on the open fd, bounded reads with `.take(MAX_MEDIA_BYTES + 1)`, and moved `resolve_scoped`/`canonicalize` in dir/open handlers to `spawn_blocking`.
  - `crates/mew-daemon/src/{lib,session}.rs`: moved `UploadAttachment`/`GetAttachment` base64 + `BlobStore` work into `spawn_blocking`, added `idle_summary_started: AtomicBool`, cleaned `python_sessions` and uncontended `loading` entries in `unload_detached`, and deleted newly created sessions on `NewSessionInGroup` failure.
  - `crates/mew-daemon/src/terminal.rs`: merged PTY reads and commands into one bounded `mpsc::sync_channel(128)` and bounded `event_tx`, removing the 25ms `recv_timeout` poll floor.
- Phase 4:
  - `crates/mew-agent/src/events.rs`: appended `signature` and `encrypted_content` reasoning deltas instead of overwriting + unit test.
  - `crates/mew-agent/src/agent.rs`: bounded `classifier_cache` at 512 entries, cleared `rp.signature` when reasoning truncation mutates `rp.text`, moved `start_subagent` cap check and slot insertion under the same lock to fix the TOCTOU race, and capped per-job `ShellJob` output buffers at 2 MiB with a single truncation notice.
  - `crates/mew-agent/src/runner.rs`: cached compiled `jsonschema::Validator` instances (cap 64) in `cached_schema_validator`.
  - `crates/mew-agent/src/python.rs`: switched `update_policy` to `Handle::try_current().spawn(...)` when on a Tokio runtime (keeping `std::thread::spawn` fallback), applied `process_group(0)` on Unix even when `options.isolated` is set, and enforced a single 600s wall-clock deadline with `timeout_at`.
  - `crates/mew-provider-{anthropic,openai,responses}/src/lib.rs`: configured `connect_timeout(15s)` and `pool_idle_timeout(90s)` on `reqwest::Client`. In Anthropic: cleared `current_event` on every `data:` line, added `handle_message_start` capturing input/cache tokens, and set `current_reasoning_part` on `redacted_thinking` so `content_block_stop` emits `PartEnd` + unit tests.
  - Left `crates/mew-agent/src/manifest.rs` unchanged after confirming `tiktoken` 3.8.3 already caches `&'static CoreBpe` internally.
- Verified:
  - Phase 3 (`4874b0b`): `mew-daemon --lib -- outbox remote terminal attachments files` passed (after updating `failed_device_revocation_keeps_the_authorized_device` to `chmod 0o555` parent dir on Unix) and pre-commit hook passed.
  - Phase 4 (isolated temp `MEW_*_DIR`): `mew-provider-anthropic` 20/20, `mew-provider-openai` 24/24, `mew-provider-responses` 53/53, `mew-agent` targeted suite 155/155 (149/155 sandboxed + 6/6 isolated-python tests with `sandbox-exec` access).
  - Workspace gates: `cargo --config 'build.rustc-wrapper=""' fmt --all -- --check`, `RUSTC_WRAPPER="" RUSTC_WORKSPACE_WRAPPER="" cargo clippy --offline --locked --all -- -D warnings`, `bash scripts/arch-check.sh`, and `theme_codegen -- --check` (all passed).
- Deferred: `Session::prompt_receipts` cap, `SessionManager::idle_list_cache`, sqlite/blob store migration, splitting `mew-daemon/src/lib.rs` and `mew-mobile-core/src/lib.rs`, binary PTY / QUIC multi-stream, schema codegen, collapsing `mew-mobile-core`/`DaemonClient` into `mew-client-core`, and re-running `pnpm` checks when online.

### Artifact CORS fix, `prompt_receipts` cap, `idle_list_cache`, and cross-app verification (2026-12-21)
- `crates/mew-web-bridge/src/lib.rs`: added `Access-Control-Allow-Origin: *` on `/artifact-runtime/*` static responses (required by opaque-origin sandboxed artifact iframes loading `/artifact-runtime/preact.mjs`) while keeping `/` and `/artifacts/*` without wildcard CORS on the raw loopback server. Added regression test `artifact_runtime_sets_cors_while_app_root_does_not` in `crates/mew-web-bridge/tests/assets.rs`.
- `apps/mew-electron/main.cjs`: added `Access-Control-Allow-Origin: *` in the `persist:mew-ui` `mew://` protocol handler for `/artifacts/*` and `/artifact-runtime/*` responses (not reachable from external browser tabs).
- `crates/mew-daemon/src/session.rs` and `crates/mew-daemon/src/lib.rs`:
  - Replaced `Session::prompt_receipts` `HashMap` with FIFO-bounded `PromptReceipts` (`MAX_PROMPT_RECEIPTS = 256`, in-place updates without duplicate queue entries), and fell back to `mew_session::Reader::has_prompt_receipt` (guarded by `validate_session_id`) when active in-memory lookup misses so evicted receipts still resolve.
  - Added `SessionManager::idle_list_cache` keyed by `(meta.json, policy.json, session.jsonl)` `(mtime, len)` stamps, refreshing `workspace_path` on hits, pruning deleted/active entries in `list()`, and invalidating explicitly in `update_metadata` and `delete`.
  - Added unit tests `prompt_receipts_evict_fifo_and_update_in_place` and `idle_list_cache_populates_invalidates_and_prunes`.
- Verified:
  - `mew-web-bridge`: lib 6/6, `assets` 8/8 (with loopback access).
  - `mew-daemon`: `integration` 60/60 (with loopback access), lib targeted suite (`session::tests request_tests outbox remote terminal files attachments`) 85/85.
  - JS/Electron suites: `@mew/electron test:unit` 36/36 (1 skipped), `@mew/web-client test` 64/64, `mew-web-ui test` 49 files / 396/396.
  - Workspace gates: `cargo fmt --all -- --check`, `cargo clippy --offline --locked --all -- -D warnings`, `bash scripts/arch-check.sh`, and `theme_codegen -- --check` (all passed).
- Remaining deferred: sqlite/blob store migration, splitting `mew-daemon/src/lib.rs` and `mew-mobile-core/src/lib.rs`, binary PTY / QUIC multi-stream, schema codegen, collapsing `mew-mobile-core`/`DaemonClient` into `mew-client-core`, and iOS test/XCFramework rebuild (`just ios-core` / `just ios-test`, optional).

### Compaction and context occupancy accuracy across provider, daemon, desktop, and iOS (2026-12-22)
- `crates/mew-provider-anthropic/src/lib.rs`: normalized `usage.input` to total prompt tokens (`uncached + cache_read + cache_write`) in `handle_message_start` and `handle_message_delta`, matching OpenAI/Responses and manifest accounting.
- `crates/mew-agent/src/turn.rs`: subtracted `cache_read + cache_write` before multiplying by `input_price` so cached tokens are not double-charged in cost estimation.
- `crates/mew-daemon/src/lib.rs`: cleared `last_context_tokens` and `meta.context_tokens` and broadcast `SessionUsageChanged { context_tokens: None }` on `/clear`; cleared `last_context_tokens` when mid-turn compaction completes (`!active && removed > 0`).
- `crates/mew-client-core/src/reducer.rs`: updated `session.context_tokens` on live `ProviderEventWire::MessageEnd` when `usage.input > 0`. Updated two `registry.rs` failure-path tests to `chmod 0o555` parent dir on Unix (matching `write_private_file`'s unique sibling temp names from Phase 2B).
- `mew-web-ui/src/stores/session.ts`: added `resolveContextWindow` to seed `contextWindow` from `availableModels` on `setAvailableModels`, `setCurrentModel`, and `session-ready`; reset `contextTokens`/`contextTokensKnown` on `onSessionCleared`. Added unit test in `mew-web-ui/src/__tests__/store.test.ts`.
- `mew-ios/mew/{AppStore,ChatView}.swift`: added `SessionUsage.contextTokens: UInt64?` (ABI-compatible with existing XCFramework) and `AppStore.deriveContextTokens(from:)` so the usage ring reflects current context occupancy rather than cumulative `inputTokens`, shows `"Context unknown"` after compaction, formats token counts (`k`/`M`), and colors warning/error tiers at `70%`/`85%`. Refreshed from Rust core before adding a fallback compaction divider to avoid duplicate UUID rows. Added unit test `testContextTokensTrackLatestMessageAndClearOnCompaction` in `mew-ios/mewTests/AppStoreEventHandlingTests.swift`.
- Verified: `mew-provider-anthropic` 20/20, `mew-client-core` 54/54, `mew-daemon` lib (`session::tests request_tests`) 53/53 + `integration -- e2e` 33/33, `mew-agent --lib -- turn` 48/50 (2 known sandboxed AGY failures), `mew-web-ui` 49 files / 397/397, `mew-ios` `mewTests` 170/170, plus `fmt`, `clippy --all`, and `arch-check.sh`.

### Glanceable code mode (`python`) cell renderer on desktop and iOS (2026-12-22)
- `mew-web-client/src/index.ts` and `mew-web-ui/src/stores/session.ts`: passed through optional `ToolStateCompleted.images` and `isError` on `ToolPart` (for `emit_image` previews and distinct error/reset styling).
- `mew-web-ui/src/lib/python-calls.ts`: extended `parsePythonCalls` to handle `tools.call("name", ...)` and multiline call arguments up to the matching closing paren.
- `mew-web-ui/src/components/tool-call-card.tsx`: added dedicated `PythonCellCard` with a quiet 1-line row (`py` pill, status icon, target-preserving summary, `N calls · duration`), 1 live sub-line when running, 1 inline error/reset line when failed, inline `emit_image` previews, and a 2-tab drawer: `Calls` (flat expandable nested rows with targets, `output_bytes`, full input/untruncated error, plus integrated `Output`/`Error`/`Session reset` block with Copy) and `Code` (single highlighted source block with Copy, removing the duplicate `Original Python` block).
- `mew-ios/mew/ConversationActivity.swift`: added `.python` and `.write` (`"Wrote"`) kinds, `description`/`reason` support, `file_path`/`file` lookup, and `pythonSummary`/`parsePythonCalls`/`nestedTarget`/`pythonSource` helpers.
- `mew-ios/mew/MessageItemView.swift`, `ChatView.swift`, and `AppStore.swift`: added `PythonCellRow` matching the desktop glanceable layout (2-tab `Calls` with integrated output/error/reset + `Code`, theme-tokenized status colors, bounded scroll, Copy buttons, expandable nested rows), passed `liveNestedCalls` into `ToolHistoryView`, and handled orphan `nestedToolEnded` events.
- Verified: `@mew/web-client` 64/64 + `tsc --noEmit` + `build`, `mew-web-ui` 49 files / 398/398 + `tsc -b && vite build`, `mew-ios` `mewTests` 171/171 (after updating 3 `write` title assertions in `ConversationActivityTests` from `"Edited"`/`"Editing"` to `"Wrote"`/`"Writing"`).

### iOS tool call parity and `mew-mobile-core` streaming fixes (2026-12-22)
- `crates/mew-mobile-core/src/lib.rs`:
  - Stopped reasoning/tool `PartDelta` events from leaking into `CoreEvent::TextDelta` (now checks the target part in `ss.shared.messages` is `Part::Text`).
  - Forwarded `ServerMessage::ToolStart`, `ToolProgress`, and `ToolEnd` as `CoreEvent::PartUpdated { part_kind: "tool_call", state }` so live tool output refreshes instead of staying blank until completion.
  - Added unit test `reasoning_deltas_do_not_emit_text_delta_and_tool_progress_emits_part_updated`.
  - Updated `daemon_rename_reports_persistence_failures_through_the_mobile_api` to `chmod 0o555` parent dir on Unix (matching Phase 2B `write_private_file`'s unique sibling temp names).
  - Note: these Rust changes take effect in the iOS app after rebuilding the XCFramework via `just ios-core`.
- `mew-ios/mew/ChatView.swift`: invoked `onCancel()` in `AskUserSheet` Cancel for main-agent questions as well as subagent questions so cancelled prompts do not remain pending on the daemon.
- `mew-ios/mew/MessageItemView.swift`: rendered `.file` parts inside `WorkGroupRow` (reusing `InlineMediaCard` / compact attachment pill), wrapped `GenericToolCallRow` `Input`/`Output` in bounded `ScrollView` (`maxHeight: 220`), added an Output `Copy` button, tokenized `nestedColor` with `theme` colors, and aligned the chevron to rotating `chevron.right`.
- Verified: `mew-mobile-core --lib` 73/73 (with network/netmon access), `mew-ios` `mewTests` 171/171, `cargo fmt --all -- --check`, `cargo clippy --offline --locked --all -- -D warnings`, and `bash scripts/arch-check.sh`.

### Dynamic relay token reload, unused Cargo dep cleanup, stale docs, and XCFramework rebuild (2026-12-22)
- `crates/mew-web-bridge/src/{desktop,lib}.rs` and `crates/mew/src/commands/desktop_host.rs`: added `TokenProvider`, `DesktopRelay::bind_with_token_provider`, and `DesktopRelayRoutes::register_loopback_with_token_provider` so `desktop-host` re-reads `daemon-tcp-<port>.token` on each upstream loopback connect instead of caching a stale token across daemon restarts. Added `token_provider_reloads_rotated_token_on_reconnect`.
- Removed stale `mew-provider-router` references from `docs/development/dev-providers.md` and `docs/development/dev-architecture.md`.
- Removed all remaining unused Cargo dependencies (`directories` from `mew-config`/`mew-skills`/`mew-catalog`/`mew-session`, `tokio` from `mew-context`, `serde`/`serde_json`/`tokio` from `mew-hashline`, `chrono` from `mew-message`/`mew-catalog`, `mew-message` from `mew-prompts`, `reqwest-retry`/`reqwest-middleware` from `mew-provider-anthropic`/`mew-provider-openai` and root `Cargo.toml`) and refreshed `Cargo.lock` offline.
- Rebuilt `mew-ios/MewMobileCore/XCFramework/mew_mobile_core.xcframework` and Swift bindings via `just ios-core` so the `mew-mobile-core` reasoning-delta leak and live `ToolProgress` fixes are live in the iOS app.
- Verified: `cargo clippy --offline --locked --all -- -D warnings` (0 warnings), `bash scripts/arch-check.sh`, `theme_codegen -- --check`, `mew-web-bridge` lib 7/7 + `assets` 8/8 (against rebuilt `mew-web-ui/dist/`), `just ios-core` succeeded, and `mew-ios` `mewTests` 171/171 passed against the rebuilt XCFramework.

### Default code mode for Gemini models (2026-12-23)
- `crates/mew-agent/src/agent.rs`: extended `Agent::uses_code_mode_for` to default `gemini-*` models to code mode across providers alongside `deepseek-*` (still overridden by explicit `[code_mode]` / `[code_mode.models]` settings).
- Added unit test `gemini_models_default_to_code_mode_across_providers` in `crates/mew-agent/src/tests.rs`.
- Verified: `mew-agent --lib -- gemini_models_default_to_code_mode deepseek_models_default_to_code_mode` (2/2) and `cargo clippy --offline --locked -p mew-agent -- -D warnings` (0 warnings).

### AGY replay budget normalization and truncation ceiling fix (2026-12-22)
- `crates/mew/src/setup/antigravity.rs`: extracted `LocalAgyProvider::normalize_request` (resolving default model/effort and taking `request.reasoning`) and called it from `replay_budget` as well as `stream` and `stream_auxiliary`. Previously `replay_budget` forwarded `request.reasoning` untouched, causing `AgyProvider::checked` to fail and silently fall back to full-replay sizing on sessions with a thinking variant, which triggered `prune_stale_tool_outputs` and broke ACP continuity (`HistoryPrefixChanged`).
- `crates/mew-agy/src/provider.rs`: added `tracing::debug!` logs when `AgyProvider::replay_budget` skips delta budgeting due to `checked(request)` errors or `match_continuity` mismatches.
- `crates/mew-agy/src/transcript.rs`: lowered `MAX_REPLAY_TEXT` from `384 * 1024` to `160 * 1024` (90% threshold at ~144 KiB) to stay below `agy acp`'s observed ~192 KiB `<USER_REQUEST>` tail-truncation limit on cold-start full replays. Kept `Latest user message:` after historical replay/attachments as intended by commit `881c113`.
- Added hermetic test `setup::antigravity::tests::replay_budget_normalizes_reasoning_and_reuses_delta_budget` (via `#[cfg(test)] LocalAgyProvider::with_ready_provider`) verifying that a follow-up turn with `reasoning` set and >`MAX_REPLAY_TEXT` history reports a delta budget (`< 1024`) and reuses the single live AGY process.
- Verified: `mew-agy` lib 26/26 (1 ignored) + integration 89/89 (5 ignored), `mew` `antigravity` 19/19, `mew-agent` `replay_budget` 7/7, and `cargo clippy --locked -p mew-agy -p mew -p mew-agent --tests -- -D warnings`.

### Pre-turn compaction divider ordering in web UI (2026-12-22)
- `mew-web-ui/src/components/turn-item.tsx`: added a `beforeWork` bucket in `compactionParts` for compaction messages occurring before the first assistant message in a turn, rendering them above the assistant work block instead of underneath tool calls. Mid-turn (`beforeResponse`) and post-turn (`afterResponse`) compaction ordering is unchanged.
- `mew-web-ui/src/__tests__/turn-item.test.tsx`: added test verifying DOM order (`user -> pre-turn compaction -> work -> mid-turn compaction -> response`) in both live and settled turns.
- Verified: `pnpm --filter mew-web-ui test` (49 files, 399/399) and `pnpm --filter mew-web-ui build`.
