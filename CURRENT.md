# 2026-09-28 — Responses: surface raw reasoning text and non-lite summaries

mew only created a reasoning part for Responses Lite models, so a non-lite
reasoning item's `reasoning_summary_text` deltas found no part to attach to and
were dropped. The part is now created on `output_item.added` for every model,
and `response.reasoning_text.delta`/`.done` (the model's raw `content`, as
opposed to its `summary`) route to the same handlers as the summary deltas.
`StreamState.use_responses_lite` became write-only and was removed.

Whichever of summary/content arrives is shown; mew's message model has a single
`text` field, so both arriving would concatenate. (Codex has separate
`summary`/`content` and shows the summary unless `show_raw_agent_reasoning` is
set, but its SSE processor does handle both event families.)

Verified `cargo test --all` (101 suites), `cargo clippy --all -- -D warnings`,
and `cargo fmt --all --check`.

# 2026-09-28 — TUI: hide encrypted traces, label them as traces

Responses Lite reasoning arrives as opaque `encrypted_content` with no readable
summary (the replayed item carried `"summary": []`), so the TUI rendered a
"thinking · 0 lines" header that expanded to nothing. Reasoning parts with no
text are now skipped entirely; a trace that *does* carry a readable summary is
still rendered in full. The collapsed header count is relabelled from
"N lines" to "1 trace"/"N traces".

Verified the four new render tests plus `cargo test --all` (101 suites),
`cargo clippy --all -- -D warnings`, and `cargo fmt --all --check`. The five
golden frames are unchanged: the reasoning golden renders the expanded header,
which carries no count.

# 2026-09-28 — ratatui-mdstream: panic on unclosed bold/strikethrough

`parse_inline` scanned for `**`/`__`/`~~` with `while end + 1 < bytes.len()`,
which stops at `end == len - 1`. When the closing marker was absent and the
string ended in a multi-byte character, `&text[start..end]` panicked with
"byte index N is not a char boundary" (hit mid-stream: model output ending in
an em-dash, CJK, or emoji right after an unclosed marker). Even when it did not
panic it dropped the final byte of the text.

Both scans now use a shared `find_marker` helper that returns the marker's
index when present and `None` otherwise; an unclosed marker styles the
remainder of the string, matching how the italic branch already behaved.
Regression tests cover unclosed bold with ASCII, em-dash, CJK, and emoji
tails, plus unclosed strikethrough.

Verified `cargo test --all` (101 suites), `cargo clippy --all -- -D warnings`,
and `cargo fmt --all --check`.

# 2026-09-28 — Codex/Responses: replay reasoning under its original item id

Replaying a reasoning item with `encrypted_content` failed with "Encrypted
content item_id did not match the target item id": the wire builder fabricated
a fresh `rs_<ulid>` for the item `id`, but the API binds the encrypted blob to
the id it issued it under. `ReasoningPart` gains `provider_item_id`, populated
from `response.output_item.added` during streaming and echoed verbatim by the
request builder. When it is absent (parts persisted before this change, or
providers without an item id) the `id` field is omitted rather than invented,
matching Codex, whose `ResponseItem::Reasoning.id` is optional.

Verified `cargo test --all` (101 suites), `cargo clippy --all -- -D warnings`,
and `cargo fmt --all --check`. Not verified against the live Codex backend.

# 2026-09-28 — split mew-provider-responses into modules

`lib.rs` had grown to 2,967 lines, over half of it tests. Split into:

- `lib.rs` (119): crate docs, `Adapter` + `AdapterAuth`, constructors,
  `build_auth_headers`
- `provider.rs` (338): `impl Provider` — retry/stream loop and `list_models`,
  with its tests
- `request.rs` (1,208): request-body and wire-message construction, with its
  tests
- `stream.rs` (1,245): SSE `StreamState`/`ToolCallAccumulator`, the `handle_*`
  event handlers, and part helpers, with its tests
- `test_support.rs` (101, `cfg(test)`): shared `make_adapter`, `make_message`,
  `CodexCacheRestore`, `TestOAuthProvider`

`build_auth_headers`, `build_request_body`, and `read_stream` became
`pub(crate)` so cross-module callers resolve; the public surface (`Adapter`,
`oauth`) is unchanged. Verified `cargo test -p mew-provider-responses` (53
tests), clippy `-D warnings`, fmt, `cargo build -p mew`, and `just arch-check`.

# 2026-09-28 — Codex/Responses 400: reasoning input items need `summary`

`mew-provider-responses` omitted the `summary` field when re-sending a reasoning
item with `encrypted_content`, so the Responses API rejected the request with
`Missing required parameter: 'inputN.summary'`. In the vendored Codex protocol
(`sourc/codex/codex-rs/protocol/src/models.rs`), `summary: Vec<ReasoningItemReasoningSummary>`
has no `skip_serializing_if`, so it is always emitted and the API treats it as
required. The builder now always emits `summary`, carrying the captured summary
text (`ReasoningPart.text`) as `[{"type":"summary_text","text":...}]` when
non-empty and `[]` otherwise; `encrypted_content` still carries the reasoning.

Verified `cargo test -p mew-provider-responses` (53 tests), `cargo clippy
-p mew-provider-responses --all-targets -D warnings`, and `cargo fmt --check`.
Not verified against the live Codex backend (no credentials here).

# 2026-09-28 — TUI Enter accepts the highlighted slash command

The TUI composer submitted the raw slash prefix on Enter, so a partial name like
`/mode` fell through to the model as an unknown command instead of selecting the
highlighted `/model`. Commit `0524c7e` had dropped Enter-completes in favor of
Tab-only completion, but its stated rationale (losing arguments such as
`/goal fix the bug` → `/goal`) never applied: the autocomplete only stays open
for a bare command-name prefix, and any argument introduces a space that closes
it. Enter now runs the highlighted entry in one press when the menu is open and the
input does not already name a command, matching the desktop composer's intent.
A query that names a command (or carries arguments) still submits as typed.

Verified the new regression tests, the full `mew-tui` suite, `cargo clippy
-p mew-tui --all-targets -D warnings`, and `cargo fmt --check`.

# 2026-09-27 — fix where the global AGENTS.md is read from

`mew-context` resolved the global context directory with
`directories::ProjectDirs`, which on macOS is
`~/Library/Application Support/computer.mew.mew`. The rest of mew (and
`mew-config/src/paths.rs`, which says all crates should share its helpers) uses
XDG `~/.config/mew`. So the documented `~/.config/mew/AGENTS.md` was silently
ignored on macOS, `MEW_CONFIG_DIR` had no effect on context, and the
`~/.claude/CLAUDE.md` fallback masked it. Found while reviewing `mew debug
context` output.

`mew-context::config_dir` now mirrors `mew_config::config_dir`: `MEW_CONFIG_DIR`
override, else `$XDG_CONFIG_HOME/mew` (or `~/.config/mew`) on Unix, else the
platform strategy. Dropped the now-unused `directories` dependency and added
`etcetera`.

Resolution and global loading were split into pure helpers (`config_dir_with`,
`default_config_dir`, `load_global(config_dir, home)`) so they can be tested
without mutating process env. That mattered: an earlier env-mutating test proved
flaky because it made a global `AGENTS.md` appear mid-run, and several existing
loader tests matched `find(|f| f.path.ends_with("AGENTS.md"))`, which then
resolved to the global file. Those tests are now scoped to their temp dir —
required anyway, since a developer who creates `~/.config/mew/AGENTS.md` would
otherwise hit the same failure. Tests cover the override, the XDG default, the
global-file precedence and `.claude` fallback; verified end-to-end that
`MEW_CONFIG_DIR=<dir> mew debug context` lists `<dir>/AGENTS.md` and that the
default case is unchanged where `~/.config/mew/AGENTS.md` does not exist.
`cargo test -p mew-context` (30, stable across 12 runs) passes with and without
a global `AGENTS.md`; `-p mew-prompts` (61), `-p mew` (152),
`cargo clippy --all -- -D warnings`, `cargo fmt`, `just arch-check`, and
`just deps` are clean.

# 2026-09-27 — add `mew debug context` to inspect the assembled context

`mew debug context` prints a tree of every source feeding the system prompt:
filesystem context files (global `AGENTS.md`/`CLAUDE.md`, then per-directory
`AGENTS.md`/`CLAUDE.md`, `.mew/AGENTS.md`, `.mew/wiki.md`) plus the built-in VFS
resources (`mew://...`) inlined by templates, grouped under a `mew://` node.
`--full` prints the fully assembled system prompt — base scaffold, context
blocks, and skills listing — via a shared snapshot helper that builds a real
session agent with a `FakeProvider`, so no credentials or network are needed.

Template resolution is real, not scanned: `mew-prompts` gained a thread-local
`record_transclusions` recorder that the `transclude` function feeds, so the VFS
list reflects only the branches actually taken (a single provider-specific
`base_*` variant) and follows nested transclusions. `build_system_prompt_snapshot`
returns `(prompt, vfs_resources)`, so the tree and `--full` are two views of the
same resolve.

Making `build_session_agent` take an injected provider (instead of building one
itself) let the debug path reuse the exact production wiring without a provider.
Also routed non-TUI tracing to stderr so `--full` and other command stdout stay
clean for piping; the daemon already did this, the CLI path was using the
default stdout writer. Removed a duplicate `#[test]` attribute in
`mew-prompts::template` that clippy rejected under `-D warnings`.

Tests cover tree grouping, chain collapsing, `~` abbreviation, the VFS subtree,
combined files+VFS, the empty case, transclusion recording (taken branch,
dedupe, missing paths), and an end-to-end snapshot assertion. `cargo test -p mew`
(152) and `-p mew-prompts` (61), `cargo clippy --all -- -D warnings`, `cargo fmt`,
and `just arch-check` are clean; both `mew debug context` and `--full` were
exercised against this repo.

# 2026-09-12 — make desktop persona and model pickers usable

Persona options now size to their wrapped content inside a bounded scroll area,
so longer descriptions no longer clip the next option. The model picker adds a
focused, IME-capable search field with case-insensitive matching across model
IDs, providers, names, and descriptions, plus clear and empty-result states;
choosing a model restores composer focus instead of leaving the hidden search
field active.
Picker wheel events stop at the overlay, keeping the conversation from scrolling
behind it while the model list remains virtualized. Coverage includes model
matching and updated picker sizing; the rebuilt debug bundle was exercised with
persona selection, model filtering, clearing, empty search, and model-list wheel
scrolling. `cargo test -p mew-desktop` (107), clippy, fmt, `just arch-check`, and
`git diff --check` are clean.

# 2026-09-12 — stabilize transcript prepends and add conversation scrolling

Desktop history loading now splices newly fetched rows into the existing GPUI
list instead of resetting it, shifts saved transcript anchors with prepended
messages, and preserves the same visible message while older pages arrive. The
conversation view also has a native-looking, accessible scrollbar backed by
`ListState`, with track navigation, thumb dragging, bottom-follow restoration,
and live updates during wheel scrolling. Coverage includes the prepend-row
invariant and the full desktop test suite. `cargo test -p mew-desktop`, clippy,
`just arch-check`, formatting, and `just desktop-dev` all pass; the rebuilt
bundle was exercised visually with wheel scrolling, track clicks, and thumb
dragging.

# 2026-09-12 — simplify the desktop composer controls

Refreshed the GPUI composer around one compact model-and-effort control. The
attachment action is now a quiet plus button, permission and persona remain
available without competing with send, and the separate thinking trigger is
gone. The model popover keeps search and virtualized results, adds an effort
track with named snap points, and returns focus to the composer after a
selection. Verified the desktop test suite, clippy, arch-check, formatting and
diff checks, then used `just desktop-dev` to exercise model search, effort
selection, focus return, and isolated picker scrolling over a populated
transcript.

# 2026-09-12 — make effort and picker positioning direct

Made the effort control genuinely draggable with bounded pointer-to-stop
mapping and release handling, while retaining keyboard and click access. Model
rows now use smaller, single-line ellipsized text so long provider names cannot
overlap descriptions or neighboring rows. The composer keeps the model trigger
right-aligned, and the picker itself anchors by its right edge so changing the
selected effort does not move the overlay. Verified drag changes from high to
max and back to off in `just desktop-dev`, with the popup staying fixed.

# 2026-09-12 — give the effort track a direct, themed motion pass

Reworked the effort control to mirror the Codex treatment: a themed accent
progress path, small accent stop markers, a white themed thumb with an accent
center, and shared endpoints between the track and labels. Dragging now follows
the pointer continuously, then eases the thumb and fill into the nearest named
stop on release. The animation uses GPUI's reduced-motion-aware animation
wrapper and all colors resolve through the active theme. Verified the rebuilt
control visually by dragging high → max and max → off in `just desktop-dev`.

# 2026-09-12 — keep outside clicks out of the effort drag

The effort track now ignores mouse-up events unless a pointer drag is active.
This keeps the optimistic selected stop separate from the live drag position,
so clicking elsewhere after a completed drag cannot move the slider. Added a
focused regression assertion and verified the desktop tests, clippy, formatting,
and diff checks.

# 2026-09-12 — align multi-stop effort geometry

Widened the model picker and derived the effort track inset from the number of
available stops, keeping the line, thumb, markers, and labels on one coordinate
system as thinking levels grow beyond four. Added geometry assertions for the
seven-stop case. Verified the full desktop tests, clippy, formatting, diff
checks, and the rebuilt picker with a real drag plus an outside-click guard.

# 2026-09-12 — keep effort options accessible after model switches

Fixed a GPUI accessibility-tree panic when reopening models with a catalog
provided `off` thinking variant. The picker already adds its own `Off` stop, so
both entries previously generated the same accessibility id; effort options
now use stable index-based ids. Added a regression test covering the duplicate
case. Verified all desktop tests, clippy, formatting, diff checks, and a visual
select/reopen pass for qwen3.8-max-preview with the effort picker open.

# 2026-09-12 — center the effort thumb marker

Centered the accent marker inside the effort thumb so it no longer renders as
an offset dot at the thumb's top-left edge. Verified the full desktop tests,
clippy, formatting, diff checks, and a fresh packaged visual pass with
qwen3.8-max-preview selected.

# 2026-09-12 — define separate desktop distribution

Captured the packaging direction in
`notes/mew-desktop-distribution-plan.md`: CLI/TUI artifacts stay independent,
the native client gets architecture-specific macOS DMGs and archives with its
daemon and CEF runtime bundled, and signing/notarization plus auto-updates are
deferred until Apple developer credentials are available.

# 2026-09-12 — package unsigned native desktop releases

Added `just desktop-package` and a macOS release wrapper that stamps the
workspace version into the app and helper plists, stages the bundled daemon,
CEF runtime, and generated notices, emits architecture-qualified DMG and ZIP
artifacts, and writes SHA256 checksums. `mew --version` now exposes the semver
release identity while daemon diagnostics retain the git revision. The tag
workflow publishes desktop assets separately from CLI/TUI tarballs, with
signing and notarization omitted.
Verified the arm64 release build, DMG mount/integrity, archive contents,
checksums, packaged app launch, model selection, focused Rust tests, clippy,
formatting, architecture checks, and shell syntax.

# 2026-09-12 — align effort stop markers and labels

Positioned each effort marker and its hit target from the same inset stop
offset, then used centered label slots on that geometry instead of flex
centers. The track, thumb, dots, labels, click targets, and drag mapping now
share one measured coordinate system at every stop count. Added regression
assertions for stop offsets and label slot widths.
Verified the focused and full desktop tests, clippy, formatting, diff checks,
and a rebuilt `just desktop-dev` visual pass with direct selection and thumb
dragging across the deepseek-v4-pro Off/high/max picker.

# 2026-09-12 — remove duplicate qwen Off variant

Filtered catalog thinking variants that spell `off` (including padded or
capitalized values) before the desktop picker adds its own `Off` stop. Qwen
models now expose Off/low/medium/xhigh without a trailing duplicate, while
the provider catalog still retains its explicit backend off parameters. Added
a regression test for padded metadata. Verified 114 desktop tests, clippy,
formatting, diff checks, and architecture checks. The rebuilt `just
desktop-dev` launch hit the known macOS hiservices signal before the final
process could be attached for an additional visual pass.

# 2026-09-12 — reduce high-frequency scroll invalidation

Stopped the transcript scroll handler from enqueueing a second full-shell
notification on every wheel or trackpad tick; `ListState` already invalidates
the containing view for its own virtualized repaint. Session-row hover controls
now use GPUI group-hover styling, avoiding shell state updates as the pointer
crosses rows. Sidebar rows also defer cloning the full workspace-group list
until a session menu is actually open. Verified 114 desktop tests, clippy,
formatting, diff checks, architecture checks, and rapid bidirectional scrolling
in the rebuilt packaged app with the transcript scrollbar tracking correctly.

# 2026-09-12 — measure and trim desktop frame work

Added an opt-in GPUI frame probe behind `MEW_DESKTOP_FRAME_TRACE=1`. It reports
60-frame draw average/p95/max, dirty-to-draw p95, invalidation counts, and
writes the same batches to the system temp directory as
`mew-desktop-frame-trace.log`. A baseline long-transcript sample measured about
25 ms average draw time and 27–28 ms p95, making render cost rather than
duplicate scroll notifications the next target. The browser pump now ignores
duplicate address/title events so CEF metadata chatter cannot invalidate the
whole shell repeatedly. The transcript registry is also cleared at the empty
state boundary instead of on every non-empty center render.
Verified 116 desktop tests, the full Rust workspace suite (including CLI,
daemon, bridge, and integration tests), clippy, formatting, diff checks, and
architecture checks. The final `just desktop-dev` visual launch still hit the
known macOS hiservices signal-6 harness failure after prior packaged visual
scroll checks remained stable.

# 2026-09-12 — skip idle transcript selection bookkeeping

Transcript inline spans now populate the selection registry only while a
selection exists. Ordinary scrolling no longer clones and stores every visible
span's text layout just to maintain an unused selection index. Verified 116
desktop tests, clippy, formatting, and architecture checks.

# 2026-09-12 — trim plain transcript span setup

Plain markdown spans now skip empty highlight and code-font override setup
before GPUI receives the text element. This keeps the hot path focused on the
actual text layout work while preserving styled spans and selection behavior.
Verified 116 desktop tests, clippy, formatting, diff checks, and architecture
checks.

# 2026-09-11 — plan GPUI workspace-first sidebar cleanup

Added `notes/gpui-workspace-sidebar-cleanup-plan.md`, an execution-ready plan
for replacing the native desktop's session-group hierarchy with canonical
daemon-owned workspace membership. The plan preserves existing group data,
specifies workspace and task pinning, five-item progressive disclosure,
relevance-first global search, stable anchored menus, local editor handoff,
test-first implementation phases, visual QA states, and acceptance criteria.
It builds on the project discovery and shared reducer work that already landed
instead of duplicating it. Verified with `git diff --check`.

# 2026-09-11 — implement workspace-first GPUI sidebar projection

Added canonical daemon workspace identity resolution with longest-root matching,
mirrored it into `SessionInfo` and `ConversationItem`, and exposed project
metadata in `UiModel`. The native sidebar now renders workspace headers and
groups tasks by workspace, keeps pinned/attention/running/selected tasks
visible, caps normal recent tasks at five with `Show more`, expands search
across archived matches, and supports workspace-scoped new-task actions. The
relevant focused tests pass, `cargo check -p mew-desktop` passes, and
`just desktop-dev` was used for a live screenshot plus collapse, show-more,
search, and new-task interaction smoke pass.

# 2026-09-11 — persist and sync workspace pins

Added the daemon-owned `projects.json` sidecar and `PinProject` protocol
mutation. Workspace pins are validated against the canonical project list,
written atomically, and rebroadcast as `ProjectList` so connected clients
converge. The GPUI workspace header now exposes an accessible pin/unpin control.
Verified protocol roundtrip, sidecar persistence, formatting, diff checks,
daemon/desktop clippy, and a live `just desktop-dev` smoke pass that pinned,
observed reordering, and restored the test state.

# 2026-09-11 — add local workspace open destinations

Added a persisted desktop external-editor preference and a workspace split
control with a remembered primary action plus a separate chevron menu. The
menu detects available local destinations, groups editor choices separately
from actions, supports Terminal and copy-path actions, and refuses local-path
launches for remote daemon profiles. Launch arguments remain structured so
workspace paths with spaces are preserved. Verified config and desktop focused
tests, desktop check and clippy, and a live `just desktop-dev` smoke pass that
restored Zed, opened the destination menu, selected the editor, and copied a
workspace path.

# 2026-09-11 — consolidate workspace actions into a kebab menu

Simplified workspace headers to `folder name · kebab · new task`. Editor,
terminal, copy-path, and pin actions now live in one anchored workspace options
menu, removing the split open control from the row. Verified desktop check and
focused destination tests, then exercised the compact header, menu sections,
pin action, and copy-path interaction in `just desktop-dev`.

# 2026-09-11 — make thread menus floating overlays

Reworked per-thread overflow menus so they render as deferred absolute
overlays instead of inline children that remeasure and push the session list.
The existing rename, pin, archive, and group actions remain available, while
selection and Escape dismiss the menu cleanly. Verified all 105 desktop tests,
arch-check, diff checks, and a live `just desktop-dev` interaction showing the
menu anchored below a thread without row reflow.

# 2026-09-11 — keep desktop chat responsive with bounded history pages

Preserved markdown and tool-output caches across client snapshots, virtualized
tool diffs, fixed the user bubble width regression, and made the composer a
focusable accessible text field. Session attach now loads the newest history
page first; scrolling to the top requests older pages through a cursor, keeping
large sessions out of a single oversized WebSocket frame. The shared protocol,
daemon, TUI, mobile, bridge, and web client all accept the paged history shape.
Verified focused Rust and TypeScript tests, the full desktop and TUI unit
suites, clippy, arch-check, formatting, diff checks, and a fresh `just
desktop-dev` visual smoke pass with composer typing and transcript scrolling.

# 2026-09-10 — rework the TUI goal system

`/goal <text>` no longer sets the goal sight-unseen and no longer loses
text on Enter. The Enter-with-autocomplete behavior was the bug behind
"no active goal" replies: pressing Enter while the slash completion list
was showing applied the completion (replacing `/goal fix the bug` with
`/goal `) instead of submitting the typed text. Enter now always submits
what's typed; Tab applies completions. `/goal <text>` opens a new
GoalCompose modal — an editable objective using the shared readline
editor (with "edited from: <original>" when changed, and a "will
replace: <active goal>" warning when one exists), Enter to set, Esc to
cancel; nothing reaches the daemon until Accept. A local goal view
(`App.active_goal`) mirrors the daemon's state and renders a goal
section in the sidebar (objective + status) and a 🎯 status-bar pill
while a goal is in flight; it updates on set/pause/resume/clear/
complete and when an agent `propose_goal` proposal is accepted. Agent
side untouched. Coverage: 5 new tests — Enter submits multi-word slash
args, compose edit→SetGoal, Esc/empty-Enter cancel, replacing-goal
capture, and proposal-accept registering the active goal (reject leaves
it). `cargo test -p mew-tui` (258 + integration), `cargo test -p mew`,
clippy `-D warnings`, and fmt clean.

# 2026-09-10 — undo and visible cursors in every TUI text field

Follow-up to the shared readline editor. Undo is no longer
chat-input-only: `editor::UndoHistory` (state snapshots with the chat
input's 500 ms coalescing and 100-entry cap) backs the question
freeform, plan feedback, history search query, settings buffer, and
picker filter; `handle_key_with_undo` routes edits through it and binds
Ctrl+Z / Ctrl+Y on every field, and the chat input itself now uses the
same `UndoHistory` type (its three ad-hoc stack fields were replaced
with one `undo_history` field, behavior unchanged). Cursor rendering
now follows the edit position on all surfaces: the question freeform and
history-search cursors point into the text (was always the end), the
picker filter cursor measures display width instead of byte offset
(fixes drift on multibyte filters), the settings buffer's `│` marker
sits at the cursor instead of after the text, and the plan feedback
editor replaced its end-of-text `▏` glyph with a terminal cursor placed
through the same word-wrap the renderer uses. All cursor placement uses
`set_cursor_position`, so golden frames are unaffected. Coverage: 3 new
editor unit tests (coalescing, undo/redo round trip, ^Z/^Y routing) and
a freeform ^Z/^Y key-event test; the App undo tests were migrated to the
shared type's accessors. `cargo test -p mew-tui` (253 + integration),
clippy `-D warnings`, and fmt clean.

# 2026-09-10 — one readline editor for every TUI text field

The chat input had a complete readline-style editor (^A/^E/^F/^B/^D/
^K/^U/^W, Alt word moves, Home/End, undo) embedded in `App`, but every
other text field was push/pop-only: the question overlay's freeform
answer, plan feedback, history search query, the settings buffer, and
the picker filter (the last had arrow cursor moves only). All of those
now share one editing core, `crates/mew-tui/src/app/editor.rs`, which
owns the edit operations (insert/backspace/delete, char + word cursor
moves, line-aware Home/End, kill-to-end, clear) and the key router
`handle_key`. `app/input.rs` now delegates to it, so the chat input and
thin fields are driven by identical code and bindings; Enter/Esc/Tab/
arrows stay surface-specific. Each surface gained a cursor field
(freeform/feedback/history-search/settings), the picker's budget-row and
model-picker-Right special cases were hoisted ahead of the shared
router, and mutation still resets the picker selection as before. Undo
(^Z/^Y) remains chat-input-only, and the small overlays don't draw their
cursor glyph yet; both are follow-ups. Coverage: 9 unit tests for the
editor ops + router, plus key-event tests for readline keys in the
question freeform (^B/^U) and plan feedback (^A/^K). `cargo test -p
mew-tui` (249 + integration), clippy `-D warnings`, and fmt clean.

# 2026-09-10 — modal text editors stop swallowing editing/navigation keys

When the "Type your own answer" row of a user question (multi-choice
prompt) was selected, `handle_user_question_key` unconditionally treated
j/k/h/l as vim navigation and digits 1–9 as row-jump shortcuts, so those
keys couldn't be typed into the freeform answer. The handler now detects
when the freeform row is selected and routes printable keys (including
n/y) and backspace into the text while Enter/Esc (submit/cancel) and
Tab/arrows (navigation back onto option rows) keep working. The plan
approval card had the same class of bug in its feedback editor: letters
already typed (a/r/s are gated on `!editing`/Ctrl), but Tab/Left/Right
still cycled the Approve/Request-changes/Submit selection mid-edit,
which could approve the plan or submit changes while dropping the typed
feedback. Those are now inert while the feedback editor is open. Other
text surfaces (chat input, `@` picker) were already safe: their
shortcuts are modifier-gated or gated on an empty input. Coverage: four
key-event-level regression tests in `mew-tui` (j/k/h/l/digits/n/y type
into the question freeform, backspace + Enter submit, j/digit still
navigate on option rows, and the plan feedback editor keeps its
selection under Tab/Left/Right and types every shortcut letter).
`cargo test -p mew-tui` (243), clippy `-D warnings`, and fmt clean.

# 2026-09-10 — `mew daemon --status` introspection command

`mew daemon --status` reports whether the daemon is running, its PID,
build revision, socket/TCP endpoints, and uptime (exit 0 running / 1
not). Build identity is the git short hash (`<hash>-dirty` when the
tree had uncommitted changes), embedded by a new `crates/mew/build.rs`
as `MEW_GIT_HASH` and exposed via `crate::version::git_rev()`. The
daemon writes a `mew.status.json` status file next to the pidfile at
startup (version, pid, socket, port, start time); `--status` uses the
pidfile (or the status file's pid) for liveness and the status file for
metadata, then compares the daemon build to the local binary's, printing
a restart hint when they differ or when the daemon predates the current
binary. `--stop` now removes the status file too. Custom `--pidfile` is
respected on both sides. Coverage: status-file placement/round-trip,
not-running (missing pidfile and dead pid), running with status file
(version/endpoints/stale hint), and running without status file (unknown
build + restart hint); verified live against a background fake daemon.
Builds are identified by git hash rather than crate version for now.
`cargo test -p mew`, clippy `-D warnings`, and fmt clean.

# 2026-09-10 — identify OpenCode traffic with a stable conversation session

`opencode-zen`/`opencode-go` (and any provider pointed at an `opencode.ai`
base URL) now send a `User-Agent: mew/<version>` and a stable
`x-opencode-session: <session ulid>` on every chat-completions and /models
request, so the gateway can route and reuse prompt caches per conversation.
The conversation id is the mew session id, threaded into the provider build
path (`build_session_agent`, daemon model switcher, Auto/Auto+ classifier,
subagent `MainModelResolver`, and the fallback-model builder); the header is
scoped inside the OpenAI-compatible adapter, keyed off the base URL, so
non-OpenCode endpoints are untouched. Coverage: adapter header unit tests for
OpenCode vs non-OpenCode base URLs and the no-session case, plus the
existing provider/daemon suites; also dropped a pre-existing needless
`..Default::default()` in an adapter test struct literal. `cargo test -p
mew-provider-openai`, `cargo test -p mew`, clippy `-D warnings`, and fmt
clean.

# Earlier work (summarized)

Entries before 2026-09-10, newest first. Bodies dropped in the
2026-09-28 compaction; full detail is in git history.

- 2026-08-29 — shared subagent base prompt
- 2026-08-29 — expose skill descriptions to prompt templates
- 2026-08-29 — widen native GPUI chat scroll target
- 2026-08-29 — polish native GPUI session rail
- 2026-08-29 — deep UX pass for native GPUI chat and workbench
- 2026-08-29 — defer transcript scroll persistence outside GPUI list callbacks
- 2026-08-28 — improve native GPUI session rail
- 2026-08-28 — keep native GPUI sidebar visibility app-wide
- 2026-08-28 — remove completed feature plans
- 2026-08-28 — remove obsolete frontend parity plans
- 2026-08-28 — verification baseline and release checks
- 2026-08-12 — inline @-mention picker uses the chat input
- 2026-08-12 — unified @ reference picker, drop "no results"
- 2026-08-12 — landing autocomplete gets a visible surface
- 2026-08-12 — Landing autocomplete surface
- 2026-08-11 — `@` picker docks at the bottom; unknown namespace refs are silent
- 2026-08-10 — compaction renders as a collapsible tool-call-style block
- 2026-08-10 — wire builders demote images for non-vision models
- 2026-08-10 — reasoning truncator no longer breaks tool-pairing
- 2026-08-10 — skip Running tool calls in wire builders
- 2026-08-10 — read tool returns images for vision-capable models
- 2026-08-10 — namespace picker: truncate list lines so row math stays exact
- 2026-08-10 — @ picker and permission modal: display-row scrolling with real wrapping
- 2026-08-10 — scrollbar thumb reaches track bottom (all four TUI scrollbars)
- 2026-08-09 — sidebar retention for finished subagents and done todos
- 2026-08-09 — review findings fixed
- 2026-08-09 — code-review pass on orchestration branch (2 subagents)
- 2026-08-09 — orchestration phase 5: typed handoffs (plan complete)
- 2026-08-09 — orchestration phase 4: durable task registry
- 2026-08-09 — orchestration phase 3: todo ↔ subagent links
- 2026-08-09 — orchestration phase 2: concurrency cap + depth policy
- 2026-08-09 — orchestration phase 1: fan-in + leak reminder
- 2026-08-09 — orchestration assessment doc
- 2026-08-08 — namespace references: `@skill:`, `@model:`, `@subagent:` input syntax
- 2026-08-05 — TUI sidebar restructure: activity-first, static info demoted
- 2026-08-05 — fix sidebar click-to-toggle drift
- 2026-08-04 — openai provider: tolerate usage chunks with no `choices` field
- 2026-08-04 — grep tool: expose ignore/size/context controls and surface empty-result hints
- 2026-08-04 — daemon mode now reports the active thinking variant
- 2026-08-03 — Fix model picker dropping providers with shared model ids
- 2026-08-03 — daemon broadcasts context occupancy to all frontends
- 2026-08-03 — status bar shows context occupancy, not lifetime totals
- 2026-08-03 — sort TUI session rail/picker by last activity
- 2026-08-03 — fix char-boundary panics when truncating multibyte text
- 2026-08-03 — filter non-text-output models from the picker
- 2026-08-03 — verify Alibaba Token Plan setup, fix local config override
- 2026-08-03 — add Alibaba Token Plan built-in providers
- 2026-08-03 — native shell correctness and virtualization pass
- 2026-08-03 — sort sidebar sessions by recent activity
- 2026-08-03 — apply permission modes without waiting for active turns
- 2026-08-03 — render visible list bullets in TUI markdown
- 2026-08-02 — desktop session management, @-mentions, file tree, inline diffs (parity plan phase 4 batch C)
- 2026-08-02 — desktop composer parity: slash menu, history, pickers, plan feedback (parity plan phase 4 batch B)
- 2026-08-02 — desktop activity, usage, and presence parity (parity plan phase 4 batch A)
- 2026-08-02 — client-core parity items (parity plan phase 3)
- 2026-08-02 — TUI parity items 8, 5, 2 (parity plan phase 2)
- 2026-08-02 — TUI daemon-mode wiring fixes (parity plan phase 1)
- 2026-08-02 — daemon/client parity correctness pass
- 2026-08-02 — native shell UX review pass
- 2026-08-02 — float required-action prompts above the composer
- 2026-08-02 — bound desktop streaming and browser invalidation work
- 2026-08-01 — Put the native top bar on the base surface
- 2026-08-01 — Populate native pickers, theme preferences, and browser URLs
- 2026-08-01 — Let persona options size to their content
- 2026-08-01 — Keep streaming tool rows cacheable
- 2026-08-01 — Align the model picker to its trigger
- 2026-08-01 — Make daemon restart and native recovery complete
- 2026-08-01 — Bound responsive workbench and restore browser sessions
- 2026-08-01 — Make native client teardown cancellable
- 2026-08-01 — Make stalled turns retryable
- 2026-08-01 — Finish the native shell performance and overlay pass
- 2026-08-01 — Keep session identifiers stable across history loading
- 2026-08-01 — Clarify native conversation state and shell affordances
- 2026-08-01 — Finish the native visual audit pass
- 2026-08-01 — Refine native shell hierarchy and density
- 2026-08-01 — Harden review-critical native shell paths
- 2026-08-01 — Defer native browser initialization out of render
- 2026-08-01 — Make session rows fill the navigation rail
- 2026-08-01 — Move collapsed rails off-canvas
- 2026-08-01 — Finish session interaction state and tool containment
- 2026-08-01 — Make workbench sizing viewport-aware
- 2026-08-01 — Make conversation attention states explicit
- 2026-08-01 — Harden CEF app-exit teardown and native commands
- 2026-08-01 — Remove stale workspace placeholders from the shell
- 2026-08-01 — Verify native connection timing before changing transport code
- 2026-08-01 — Harden process-exit browser teardown and real-session tabs
- 2026-08-01 — Correct variable-height sidebar rows and attachment identity
- 2026-08-01 — Native bundle verification for the review pass
- 2026-08-01 — Complete native lifecycle and interaction review pass
- 2026-08-01 — Anchor preference menus above their triggers
- 2026-08-01 — Restore metadata-only catalogs and composer-safe shortcuts
- 2026-08-01 — Let model picker rows size to their content
- 2026-08-01 — Remove horizontal borders from the workbench rail
- 2026-08-01 — Preserve view state while switching sessions
- 2026-08-01 — Restore GPUI focus after native browser interaction
- 2026-08-01 — Resolve CEF assets from native app bundles
- 2026-08-01 — Remove duplicate browser labels
- 2026-07-31 — Add open-conversation tabs and collapsible shell regions
- 2026-07-31 — Reduce native shell stream update churn
- 2026-07-31 — Render markdown and virtualize native shell lists
- 2026-07-31 — Turn the composer into a real chat input
- 2026-07-31 — Split the desktop shell into focused modules
- 2026-07-31 — Stabilize conversation switching and shell motion
- 2026-07-31 — Package the native CEF helper topology
- 2026-07-31 — Animate native sidebar collapse
- 2026-07-31 — Bring required actions into the native shell
- 2026-07-31 — Add the framework-independent native diff model
- 2026-07-31 — Connect the native workbench to local diffs
- 2026-07-31 — Complete native turn controls and persona selection
- 2026-07-31 — Add native file attachments
- 2026-07-31 — Centralize native shell commands
- 2026-07-31 — Bootstrap a native PTY terminal surface
- 2026-07-31 — Move native terminal ownership into the daemon
- 2026-07-31 — Make native GPUI the default desktop workflow
- 2026-07-31 — Animate the workbench rail
- 2026-07-31 — Smoke-test the native launch path
- 2026-07-31 — Persist the native window frame
- 2026-07-31 — Persist native shell layout
- 2026-07-31 — Expose terminal search and copy controls
- 2026-07-31 — Add a stateful native terminal grid
- 2026-07-31 — Verify native rail motion visually
- 2026-07-31 — Add the native browser portal boundary
- 2026-07-31 — Decouple native browser packaging from the Tauri shell
- 2026-07-31 — Complete the native browser focus boundary
- 2026-07-31 — Restore markdown wrapping inside native transcript rows
- 2026-07-31 — Compact native chrome and Tabler controls
- 2026-07-31 — Bundle and persist native terminal typography
- 2026-07-31 — Bound transcript markdown work per virtualized row
- 2026-07-31 — Move native terminal rendering to libghostty
- 2026-07-31 — Keep streaming updates on the lightweight path
- 2026-07-31 — Make native CEF development self-contained
- 2026-07-31 — Extract the iroh desktop transport
- 2026-07-31 — Wire native iroh profiles into the desktop client
- 2026-07-31 — Persist native connection profiles
- 2026-07-31 — Keep mobile protocol translation compatible
- 2026-07-31 — Remove the legacy Tauri desktop shell
- 2026-07-31 — Make user transcript turns content-sized
- 2026-07-31 — Inset the conversation and remove collapsed rails
- 2026-07-31 — Inset the full native workbench
- 2026-07-31 — Tighten the tab-to-shell edge
- 2026-07-31 — Add the native settings page
- 2026-07-31 — DeepSeek V4 Flash over the Responses API
- 2026-07-31 — Split settings into pages and a top-bar tab
- 2026-07-31 — Replace local workspace rail with daemon-backed groups
- 2026-07-31 — Fix grouped sidebar row overlap
- 2026-07-31 — Make session rows single-line
- 2026-07-31 — Constrain title truncation and pad the rail scroll surface
- 2026-07-31 — Guarantee visible session title ellipses
- 2026-07-31 — Show session paths beneath width-truncated titles
- 2026-07-31 — Render session paths relative to home
- 2026-07-31 — Hover session actions over compact titles
- 2026-07-31 — Center chat content at a readable measure
- 2026-07-31 — Add an auxiliary bar and hideable terminal surface
- 2026-07-31 — Move auxiliary navigation to a vertical rail
- 2026-07-31 — Clarify session hierarchy in the navigation rail
- 2026-07-31 — Add grouped-session creation and drag/drop
- 2026-07-31 — Restore native composer deletion actions
- 2026-07-31 — Align composer editing with GPUI's native input model
- 2026-07-31 — Add composer selection and caret motion polish
- 2026-07-31 — Show the focused empty composer caret
- 2026-07-31 — Add native transcript text selection
- 2026-07-31 — Extend transcript selection across rendered rows
- 2026-07-31 — Tune caret and selection contrast
- 2026-07-31 — Add syntax coloring to fenced code
- 2026-07-31 — Render reasoning and tool parts in chat
- 2026-07-31 — Use the bundled mono face for code
- 2026-07-31 — Make conversation tabs horizontally scrollable
- 2026-07-30 — Load sessions and expose model selection
- 2026-07-30 — Distinguish daemon errors from connection failures
- 2026-07-30 — Wire the native composer to daemon prompts
- 2026-07-30 — Establish the Codex-style native shell composition
- 2026-07-30 — Isolate Tokio transport from the GPUI executor
- 2026-07-30 — Add framework-independent conversation navigation model
- 2026-07-30 — Allow native desktop session commands on local daemon transport
- 2026-07-30 — Bootstrap the native GPUI desktop shell
- 2026-07-30 — Route Tauri daemon lifecycle through shared supervisor
- 2026-07-30 — Introduce typed mobile client events
- 2026-07-30 — Introduce shared daemon-wide mobile state shadow
- 2026-07-30 — Route mobile session projection through shared core
- 2026-07-30 — Add Tauri-free desktop supervisor boundary
- 2026-07-30 — Add headless client lifecycle and reconnect coverage
- 2026-07-30 — Start framework-independent desktop client core
- 2026-07-30 — Re-fix Kimi K3 tool-call response mismatch (jobblock:80)
- 2026-07-26 — Fix duplicated thinking duration across reasoning blocks
- 2026-07-26 — Fix Kimi K3 (OpenAI adapter) tool-call validation errors
- 2026-07-26 — Fix mew-prompts transclude and make it render nested content
- 2026-07-26 — Fix startup crash on unknown provider and make config loading consistent
- 2026-07-25 — Add Gleam language support to code highlighter and hashline block resolver
- 2026-07-24 — hashline test + fun facts refresh
- 2026-07-19 — Switch Kimi to OpenAI adapter + fix reasoning_content deserialization
- 2026-07-19 — Preserve full daemon provider errors
- 2026-07-19 — Avoid blocking on an uncredentialed remembered provider
- 2026-07-19 — Gate in-app browser tools to desktop sessions
- 2026-07-19 — Load the bundled web fonts
- 2026-07-19 — Add iOS-matched font preferences to web and desktop
- 2026-07-19 — Add explicit remote daemon and desktop remote modes
- 2026-07-19 — Harden remote pairing and settings lifecycle
- 2026-07-19 — Close remote lifecycle and protocol review gaps
- 2026-07-19 — Fix live remote pairing invites
- 2026-07-19 — Repair daemon listener structure and observe scope
- 2026-07-19 — Invert CEF/WKWebView layering, delete AppKit menus
- 2026-07-19 — Fix inverted transparency: opaque chrome, truly see-through WKWebView
- 2026-07-19 — WKWebView transparency take 3: drawsBackground on the view instance
- 2026-07-19 — Re-assert CEF layering on every visible claim
- 2026-07-19 — Layering inversion abandoned: CEF stays on top (WebKit composites opaque)
- 2026-07-18 — Surface real credential diagnostics instead of bare "get credential"
- 2026-07-18 — Codex-style browser workbench tabs
- 2026-07-18 — Packaged Tauri native smoke test
- 2026-07-18 — CEF renderer startup unblocked
- 2026-07-18 — Shared native browser session verification
- 2026-07-18 — Tauri dev framework preparation fix
- 2026-07-18 — Browser protocol mismatch recovery
- 2026-07-18 — Workbench tab restructuring plan
- 2026-07-18 — Resizable workbench decision
- 2026-07-18 — Resizable workbench shell implemented
- 2026-07-18 — Unified workbench tabs implemented
- 2026-07-18 — Browser lifecycle and tab routing hardening
- 2026-07-18 — Desktop browser soak and lifecycle hardening
- 2026-07-18 — Desktop browser authority and shutdown fixes
- 2026-07-18 — UI motion and surface polish
- 2026-07-18 — Browser workbench chrome cleanup
- 2026-07-18 — CEF navigation pump re-entrancy fix
- 2026-07-18 — iOS motion and surface parity
- 2026-07-18 — Native Tauri workbench menu boundary
- 2026-07-18 — Browser connection lifecycle guard
- 2026-07-18 — Browser navigation deduplication guard
- 2026-07-18 — Chat rendering stability and overflow guard
- 2026-07-18 — macOS XDG-style config directory
- 2026-07-18 — Files root navigation
- 2026-07-18 — Workbench surface picker
- 2026-07-18 — Browser omnibox and native tools menu
- 2026-07-18 — Composer surface simplification
- 2026-07-18 — Floating dock scroll containment fix
- 2026-07-18 — Unified modular workbench tabs
- 2026-07-18 — Workbench header removal
- 2026-07-18 — Composer containing-block correction
- 2026-07-18 — Full-surface composer anchoring
- 2026-07-18 — Floating composer treatment
- 2026-07-18 — Positioned floating composer
- 2026-07-18 — Workspace shell sizing correction
- 2026-07-18 — On-demand workbench tabs
- 2026-07-18 — Main request flow and focused workbench tabs
- 2026-07-18 — Read-only Files workbench
- 2026-07-18 — Bound file viewer code width
- 2026-07-18 — Isolate unwrapped file code
- 2026-07-18 — Flush file preview surface
- 2026-07-18 — Fill file preview height
- 2026-07-18 — Tighten file code leading
- 2026-07-18 — Restore live response streaming
- 2026-07-18 — Restore configured provider models
- 2026-07-18 — Bound file viewer code width
- 2026-07-18 — Bounded file viewer
- 2026-07-18 — File viewer line wrapping
- 2026-07-18 — File viewer overflow containment
- 2026-07-18 — Nested file pane sizing
- 2026-07-18 — Restore file viewer width
- 2026-07-18 — Bound file viewer code width
- 2026-07-18 — Add desktop install and daemon cleanup recipes
- 2026-07-18 — Add in-app workspace folder browser
- 2026-07-18 — Ignore filesystem browsing in TUI capture
- 2026-07-18 — Harden folder picker review findings
- 2026-07-18 — Recover from unavailable remembered sessions
- 2026-07-18 — Persist desktop daemon logs
- 2026-07-17 — Fix dev CEF Mach-port rendezvous by anchoring a main bundle
- 2026-07-17 — Add Kimi (Moonshot AI) provider
- 2026-07-17 — Tauri desktop shell scaffold
- 2026-07-17 — Tauri daemon supervision and shared host bootstrap
- 2026-07-17 — Tauri sidecar packaging and daemon ownership
- 2026-07-17 — Desktop daemon rendezvous and adversarial UX pass
- 2026-07-17 — Desktop release verification
- 2026-07-17 — Final daemon lifecycle and UX verification
- 2026-07-17 — Session rail overlap and radius restoration
- 2026-07-17 — Interactive activity panel and workspace lifecycle pass
- 2026-07-17 — Keyboard-first session and project search
- 2026-07-17 — Attention-first notification hierarchy
- 2026-07-17 — Browser-use vertical slice
- 2026-07-17 — macOS CEF authoritative-browser proof of concept
- 2026-07-17 — Tauri native sibling integration
- 2026-07-17 — CEF reopen lifecycle hardening
- 2026-07-17 — Daemon sidecar rebuild
- 2026-07-17 — Workspace surfaces design direction
- 2026-07-17 — Independent workspace surfaces implementation
- 2026-07-17 — Tauri CEF dev preparation fix
- 2026-07-17 — CEF development runtime assets
- 2026-07-17 — CEF diagnostic cleanup
- 2026-07-14 — Rework mew theming to a flat, aliased token table
- 2026-07-14 — Fix slow rasterization by caching the font system
- 2026-07-13 — Real-time streaming, flushing, tracing, and fast typing in daemon `tui-capture`
- 2026-07-13 — Daemon-connected `mew tui-capture --connect`
- 2026-07-13 — Real-provider `mew tui-capture --connect` improvements
- 2026-07-13 — Settings overlay capture verb
- 2026-07-13 — mew-raster: ~190x faster frame rasterization
- 2026-07-13 — mew-raster: fix tofu glyphs and block-element seams
- 2026-07-13 — tui-capture: animate spinner in daemon-mode recordings
- 2026-07-12 — Context Window Inspector: Steps 7, 8, 9
- 2026-01-21 — hidden `mew funfact` easter egg

# 2026-09-29 — TUI: deduplicate model picker search results

Model picker search hid section headers but kept both the Recent shortcut and
the full-list entry. Non-empty model searches now deduplicate matching rows by
full model ID. Empty searches retain both browsing sections, and identical model
names under different providers remain separate choices.

Verified the regression failed with two rows before the fix, then passed with
`cargo test -p mew-tui --lib` (266 tests). Added coverage for label and
case-insensitive description searches, distinct providers, and clearing search.
`cargo fmt --all -- --check` and `git diff --check` pass.

# 2026-10-03 — TUI: keep queued prompts behind the full daemon turn

Daemon prompt streams now close when their attached session reports Idle, after
all provider and tool events have drained. The TUI keeps its busy state until
that stream closes, including errors and cancellation shutdown. Queued prompts
and unknown slash commands use the same submission path; Up-Up prioritizes a
queued prompt after cancellation finishes. Disconnects report an error and close
both current and subsequent prompt streams.

Verified `cargo test -p mew-daemon --lib` (26 tests), `cargo test -p mew-tui --lib`
(271 tests), and `cargo test -p mew --bin mew dispatch_table_tests` (22 tests).
Scoped clippy for all targets in `mew-daemon`, `mew-tui`, and `mew` passes with
warnings denied, as do formatting, architecture, generated-theme, and diff
checks. Loopback socket tests require execution outside the filesystem sandbox.

# 2026-10-03 — Desktop: task-flow and browser UX assessment

Completed a source-based assessment of the native desktop task flow and browser,
with independent task-flow and browser assessments and current official OpenAI
documentation for projects, browser interaction, and local review. The requested
priority is projects, conversations, progress, review, and follow-ups.

The highest-impact gaps are whole-run lifecycle state in client-core, incomplete
per-session operational cwd, dropped completion alerts, active-run submission
without guidance, and review data loaded locally against HEAD with count-based
cache invalidation. Preserve the existing workspace grouping, session view state,
agent runtime, and protocol while addressing those boundaries.

Browser automation selects the native CEF endpoint only when the separate
MEW_BROWSER_CDP_PORT variable is configured. The shell restores conversation URLs
into one global page, and hides the browser by stopping its message pump. A
focused browser redesign needs explicit ready endpoints and task/page ownership,
runtime lifetime independent of panel visibility, navigation state and recovery,
and coordinated native focus/overlay visibility.

Recommended proof slice: start a task in a second project, keep status accurate
through a long tool call, send guidance, switch away and receive completion,
review fresh changes, and let human and agent use the same page while it is
hidden. Evaluate native browser composition and performance on that slice before
choosing a shell replacement. Source inspection does not justify a full rewrite.

Verified findings against the desktop, client-core, daemon, agent builder, browser
tools, and CEF implementation. Live macOS inspection remains blocked by the locked
Mac; visual scores and performance conclusions are deferred. No product code was
changed by this assessment. Existing TUI changes were verified and committed
separately as d8fd27a.

# 2026-10-03 — Cross-client runtime and recovery assessment

Expanded the UX assessment beyond desktop to the daemon, TUI adapter, shared Rust
client reducer, TypeScript SDK/web store, mobile core, and Swift application. Three
independent review lenses checked session correctness, client/protocol drift, and
runtime integration. No product source was changed. Findings below distinguish
execution defects from display and recovery defects; a shell replacement alone
would retain these failures.

## Task ownership and recovery

- The daemon cancels a running turn and removes its agent 30 seconds after its
  last client leaves. Switching conversations uses that same detach path, so a
  task cannot reliably continue while the user works in another conversation.
  Source: `crates/mew-daemon/src/lib.rs:468`.
- Attaching replays history and selected settings, but no outstanding permission,
  question, plan, or goal request payload. Pending maps retain response senders
  only. A newly attached client cannot recover the action blocking the task.
  Sources: daemon `lib.rs:953`, `session.rs:69`.
- Resume reconstructs the agent from startup provider/model, persona, thinking,
  and permission defaults, restoring messages and cwd rather than per-session
  policy. Ordinary conversation switching can trigger this reset after the same
  30-second unload. Sources: daemon `session.rs:351`, CLI `commands/daemon.rs:92`.
- Daemon sessions pass `todos_path=None`, so todo state is not persisted and
  disappears on unload. Noninteractive `run` does persist it. Sources: CLI
  `commands/daemon.rs:119`, agent `tools.rs:2165`, CLI `commands/run.rs:91`.
- The earlier per-session cwd finding affects every daemon client: context may
  load from the selected project while shell and ToolCtx still use daemon cwd.
  Sources: CLI `setup/agent.rs:508/580`, agent `tools.rs:566`.

## Session state differs between clients

- TUI's DaemonClient forwards translated events only through the channel created
  by its own `prompt()`. Attach and turns initiated by another client have no
  persistent event subscription. Assistant/tool activity and actionable requests
  are dropped while sidebar notifications can still arrive. Source: daemon
  `client.rs:161/217`.
- Desktop's shared client reducer and mobile's compatibility event layer confuse
  provider MessageEnd with completion of the full agent turn. Desktop can offer
  Send and iOS can stop showing progress while tools/continuations remain active.
  The recent TUI full-turn fix does not repair these separate reducers. Sources:
  client-core `reducer.rs:1035`, mobile-core `lib.rs:1342`.
- RequestResolved dismisses permissions in web but leaves questions and plan
  approvals interactive; TUI ignores the notification and leaves its modal open
  even after finish_turn. Sources: web `stores/session.ts:1411`, TUI
  `app/mod.rs:896/2012`. Rust client-core already resolves all required actions.
- Attach now sends only the newest 24 canonical messages. Desktop supports
  pagination; TUI, web, and iOS discard or do not expose the cursor and cannot
  reach older history. Tool continuations count against that limit. Web SDK's
  independent history cache also omits live arrivals when merging a later page.
  Sources: protocol `lib.rs:16`, daemon `lib.rs:1016`, web SDK `index.ts:1388`,
  TUI `app/mod.rs:981`, mobile-core `lib.rs:1273`.

## Runtime transitions and capabilities

- Approved handoff_plan emits PersonaSwitchRequested, but no daemon transition
  applies the builder persona. Web only changes its displayed persona; mobile
  reports PersonaSwitched; TUI stores a pending name with no consumer. The agent
  keeps its existing persona restrictions. Sources: daemon `lib.rs:3208`, web
  `stores/session.ts:1314`, mobile-core `lib.rs:1801`, TUI `app/mod.rs:2243`.
- Model switching replaces the top-level provider without updating model identity,
  catalog pricing, or the subagent runner's captured default provider. The picker,
  manifests, computed costs, and unpinned child requests can disagree. Source:
  CLI `commands/daemon.rs:261`, agent `events.rs:65`, `runner.rs:203`.
- Default-persona model pins are ignored. Manual switching announces the persona
  before building its pinned provider and silently suppresses provider failures.
  Sources: CLI `setup/agent.rs:601`, daemon `lib.rs:2351`.
- Canonical chat startup uses NopDispatcher and no discovered extensions. Plugin
  registration is skipped; declarative extension capabilities are absent. No
  production MCP discovery/connection call exists in `crates/mew`, despite the
  documented mcp.json behavior. Debug context and noninteractive run do not match
  chat capability loading. Sources: CLI `commands/daemon.rs:118`,
  `setup/agent.rs:590`, `docs/using-mew/mcp-servers.md:62`.

## Web and iOS-specific discrepancies

- OpenAI streams tool identity after PartStart. Web discards identity deltas and
  later searches by finalized call_id rather than stable part_id, leaving a
  completed live tool unnamed/pending with empty input/output. Replaying its
  finalized history renders it correctly. Sources: OpenAI provider
  `lib.rs:737/947`, web `stores/session.ts:570/727`.
- The TypeScript protocol omits GoalProposed/GoalResponse. A valid daemon goal
  request throws an unhandled-message error and has no approval UI or response
  method. Rust clients have these wire cases. Source: web SDK `index.ts:1543`.
- Web command discovery lists /help without implementing its client-side handler;
  daemon silently ignores it. Supported commands such as /goal and /wiki can
  become ordinary model prompts. SlashResult also has two transcript owners,
  appending /compact output twice. Sources: web `components/input-area.tsx:30`,
  `routes/session.$sessionId.tsx:33`, `stores/session.ts:1267`, daemon
  `lib.rs:1704`.
- Checked-in iOS AppStore does not compile against checked-in CoreEvent bindings:
  its switch lacks subagentEnd, planApprovalRequested, and goalProposed. Plan and
  goal requests also lack application handling. Source: `mew-ios/mew/AppStore.swift:407`.
- iOS applies history/stream/permission events from other connected daemons to
  the single visible conversation, discarding event identity. Responses can then
  target the selected daemon rather than the request's daemon. Source: AppStore
  `:446/467/479/503`.
- iOS sets isStreaming before sending, but disconnects and protocol errors do not
  clear it; sending on an absent connection silently does nothing. Its composer
  can remain Stop-only, with active-session errors excluded from its banner.
  Sources: AppStore `:296/408/538`, mobile-core `lib.rs:1746`.

## Verification and repair direction

A scratch executable used real daemon WebSocket handlers over in-memory duplex
streams, temporary session storage, and the existing deterministic FakeProvider
to emit an actual ask_user_question call. It confirmed that a second attach gets
history but no pending question, then that switching conversations cancels and
unloads the waiting turn after 30 seconds. The scratch Cargo project is at
`/private/tmp/mew-cross-client-audit`; it makes no external provider calls.

Review probes against actual web reducers/SDK reproduced live-versus-history tool
identity, missing goal dispatch, stale resolved questions/plans, and pagination
losing intervening live messages. A scratch executable linked to the TUI library
confirmed stale permission state after RequestResolved and finish_turn. Direct
Swift typechecking of real AppStore source against the checked-in binding module
confirmed the three missing cases. Full xcodebuild was blocked by sandboxed
SwiftPM/cache access; no successful iOS build or simulator test is claimed.
Reproduction sources are `/private/tmp/mew-cross-client-web-traces.mjs` and
`/private/tmp/mew-tui-resolved.rs`; exact TUI and Swift commands/logs are saved in
`/private/tmp/mew-tui-resolved-command.txt`, `/private/tmp/mew-tui-resolved.log`,
`/private/tmp/mew-ios-typecheck-command.txt`, and `/private/tmp/mew-ios-typecheck.log`.

Existing narrow suites pass: web store 21 tests, client-core 28 tests, and agent
handoff_plan 4 tests. These suites do not cover the failing cross-client traces;
handoff coverage asserts the request event rather than the applied transition.
An existing test-only unused_mut warning was observed in agent `turn.rs:1479`.
Native macOS visual, focus, and performance QA remains blocked by the locked Mac.

Repair the daemon's task lifetime, per-session operational state, and recoverable
required actions first. Make persona/model/capability transitions authoritative
and persistent. Then enforce one protocol contract and canonical message identity
across client projections, with a common trace corpus for tool continuations,
attach-mid-request, resolution from another client, paginated live history, and
switch/unload/resume. After these behaviors hold, build the project/task shell,
daemon-backed review, and shared human/agent browser slice identified above.
Keep the useful engine and tools while replacing duplicated state plumbing in
small verified changes. A complete engine rewrite is not justified by this audit.

# 2026-10-03 — Native-first session reliability triage

Prioritize the macOS native application and its Rust daemon/client dependencies.
Treat native mobile build/binding compatibility as a required compatibility gate,
and make only the TUI/web changes required by shared-contract changes in this
batch. Broader frontend parity and visual redesign remain queued. This entry is
triage, not an implementation record.

## First batch: reliable native sessions

1. **Remove the automatic handoff workflow.** Proposed scope is handoff_plan,
   its blocking plan approval, and the deferred automatic persona switch shared
   with switch_persona. Keep explicit persona selection and plan files. The user
   was asked to clarify whether switch_persona or personas should remain; that
   removal boundary is provisional until answered. Update built-in planner,
   builder, plan-reviewer, write_plan/edit_plan guidance and tool allowlists along
   with implementation. Do not add a replacement handoff primitive. Verification:
   planning can finish without waiting on a handoff approval, manual selection
   still works, and older history containing removed tool names remains readable.
   Retire native/wire consumers together, accounting for old running daemons and
   regenerating UniFFI bindings rather than editing generated Swift manually.

2. **Separate task lifetime from the open conversation.** Keep executing and
   waiting-for-input sessions alive while their daemon is alive; unload only
   eligible idle sessions. Switching or losing a viewer must not cancel work.
   Preserve explicit cancel/delete behavior. This does not promise that work
   survives quitting an app-owned daemon. Verification: start in A, switch to B
   beyond 30 seconds, return to A and observe the same live task; include a
   pending question, disconnect/reconnect, explicit cancellation, and idle unload.

3. **Make whole-run state authoritative in native clients.** Synchronize the
   attached session's running state with daemon activity and initial attach
   hydration rather than provider MessageEnd. Native composer, sidebar and mobile
   progress must agree during tool continuations, errors, and cancellation. Add
   desktop completion/failure feedback so work completed while viewing B remains
   discoverable. Verification: a multi-message tool turn never offers Send early;
   attach mid-run reports busy immediately; failures and disconnects release the
   composer and surface an actionable error.

4. **Recover pending input on attach.** Retain request payloads as well as response
   channels, hydrate the current actionable state, and resolve requests by stable
   IDs across clients and cancellation. Once handoff is removed, do this for the
   remaining permissions, questions, and goal approvals. Verification: reconnect
   while blocked, answer from another client exactly once, and cancel without
   leaving an actionable stale card. Any minimal TUI/web resolution fixes belong
   with this contract change; unrelated presentation work does not.

5. **Use the selected project throughout execution.** Thread session cwd through
   shell, ToolCtx, prompts, discovery, subagents and permission/workspace defaults.
   Verify with two real temporary repositories and a daemon launched in A while
   executing a native task in B. Relative reads/writes, shell pwd, loaded context,
   and child tasks must consistently refer to B.

## Second batch: operational state and compatibility

6. **Persist and apply session policy completely.** Restore model/provider,
   thinking, explicit persona, permission mode and todos after idle unload or
   daemon restart. Apply model identity, pricing and unpinned child providers
   together; a failed persona pin must report failure without claiming success.
   Verification: switch settings, create dependent todos, unload/reload, then
   inspect actual next top-level and child requests and operate on retained IDs.

7. **Close native compatibility gaps.** Native and iOS build/binding checks gate
   every earlier shared-contract change. Handle remaining subagent/goal events;
   isolate state by daemon and
   session; recover failed sends; implement usable older-history retrieval. Use
   canonical daemon traces to check native core/mobile projections. Before
   removing wire cases, exercise native app versus independently running older
   daemon and choose an explicit supported-version policy, with a visible
   incompatibility result rather than a silent missing feature. Avoid introducing
   a broad capability-negotiation framework without a concrete need.

## Next: native browser and review, then broader parity

After the first batch passes, fix the native browser endpoint/ready handshake,
task/page ownership and message-pump lifetime. Verify that hiding the panel or
switching conversations preserves the correct page, and that human and agent
operate on the same tab. Native navigation/focus and visual performance require
an unlocked Mac. Address review freshness and host provenance before expanding
review controls: same-count edits must refresh, and remote changes must come from
their daemon workspace rather than a coincidentally matching local path.

Queue full MCP/plugin/extension startup integration, web tool-identity/history/
command fixes, general TUI subscription/pagination work, and larger project/task
navigation redesign after these reliability gates. They remain tracked defects;
native-first narrows order rather than discarding them. Do not rewrite the shell
or engine as part of this triage.

Verified ordering and removal dependencies against tool registration, handoff and
switch_persona execution, built-in persona/subagent prompts, native action
consumers, daemon detach/attach, client-core activity handling, native version
handling, and mobile compatibility projection. Worktree was clean before this
append-only journal update; no product source changes or new test results.

# 2026-10-03 — Remove automatic planning handoffs

Removed handoff_plan and model-driven switch_persona, blocking plan approvals,
deferred persona events/state, transition metadata and client approval UI.
Explicit persona selection, read-only planning, plan files, write_plan/edit_plan,
and normal plan review remain. Built-in prompts now present a completed plan and
finish; selecting an execution persona is an explicit user action. Old saved tool
names and legacy persona frontmatter remain readable.

Added wire revision 1 to Ping/Pong compatibility. Native desktop, mobile and TUI
check the revision before attaching or sending session commands, with bounded
timeouts and visible update/restart errors. Missing legacy revision defaults to
0. The native supervisor refuses an incompatible existing daemon without
launching a second process. Unknown additive events remain tolerant, but malformed
handshake payloads fail explicitly. TypeScript exposes the normalized revision
while preserving ping()'s string result.

Regenerated Swift bindings and both iOS XCFramework slices from matching native
libraries. Added the remaining Swift event cases and a goal-response surface that
keeps daemon/session identity. ios-core now reuses its release generator and skips
unneeded dependency metadata rather than rebuilding the mobile library in debug.

Red regressions reproduced blocking retired calls, obsolete planner requirements,
automatic web persona changes, and acceptance of a legacy daemon before the fix.
Verified actual plan writing/ordinary completion, explicit persona selection, old
history replay, legacy/future/malformed/timeout handshakes, and authorization event
ordering. Passed agent/tools/personas/prompts suites, protocol 112, client-core 32,
local transport 4, supervisor 8, daemon 27, TUI 265, mobile 27, SDK 22 and web UI
116 tests, plus TypeScript/build checks and the tool-registry regression.
Native macOS cargo check and iOS device/simulator/host release builds pass.
The iOS simulator app compiles, links and launches; all 18 application tests pass
with clean compiler output. Workspace clippy, architecture and theme checks pass.

Concurrent native builds exhausted disk space. Removed only ignored, disposable
target/debug/incremental caches, preserved all source and build evidence, and
resumed checks with incremental compilation disabled. Native visual/focus QA
still requires an unlocked Mac. Next work is active-session lifetime.

# 2026-10-03 — Preserve active sessions without viewers

Conversation switches and final socket disconnects no longer cancel a task after
30 seconds. Idle reaping holds a weak reference and retries while a running or
queued operation owns the runtime. Unloading checks the exact active instance
and ownership under the manager lock, so a delayed attach cannot receive an
orphaned runtime and an old reaper cannot remove a newly loaded session.
Explicit cancellation remains effective; unused completed sessions still unload
and resume their persisted history. The per-session resume lock survives idle
unloading to prevent overlapping loaders.

Real duplex WebSocket regressions reproduced four failures before the fix:
switch-away cancellation, final-viewer cancellation, delayed-attach orphaning,
and stale-reaper eviction. All five lifetime tests now pass, including idle
workspace watcher shutdown, reattachment, explicit cancellation, and unloading
after cancellation. Full daemon checks passed: 27 unit, 6 command, 23 end-to-end,
5 lifetime and 6 session-management tests. Next work is authoritative run state.

# 2026-10-03 — Make native task activity authoritative

The daemon replays Running/Idle immediately after SessionReady and holds its
state lock until both replies are queued. Native projections now use session
activity for task lifetime. Provider starts and message ends only describe a
model response; token usage and manifests still update without ending the task.
Mobile no longer applies provider events twice. Desktop metadata-only snapshots
preserve the current task and required actions when the attachment is unchanged.
Swift ignores background text/part/activity events for other daemon/session
identities and restores running state from the matching snapshot.

Real compatibility tests uncovered a trusted legacy iroh peer rejecting modern
RemoteHello. Already allowlisted peers now receive RemoteReady; local TCP hello
still fails, untrusted peers remain rejected and legacy desktop capabilities
remain denied. No trust or capability restriction was removed.

Red regressions reproduced provider-boundary completion, doubled mobile usage,
metadata-only run clearing, missing attach activity and trusted-peer handshake
failure. Passed shared core 36, mobile 29, UI model 12, actual native model-source
8, daemon end-to-end 23, lifetime 6, iroh 2, TCP 7 and real mobile iroh 2 tests.
Normal macOS cargo check and scoped clippy pass. Swift parses and bindings were
regenerated from matching host metadata. Final device/simulator archives and
application tests will run after the remaining mobile recovery changes; those
results are not claimed here. Canonical generated Swift retains generator
whitespace. Next work is required-action recovery.

# 2026-10-03 — Recover required actions after attachment changes

The daemon retains each live permission, workspace approval, child approval,
question and goal payload with its original response channel. Attach resets the
target projection, sends history and then replays pending actions. Publication,
replay, resolution and cancellation are serialized. Wrong-kind and duplicate
responses do not dismiss requests; cancellation resolves all cards and suppresses
buffered requests from the cancelled turn. Closed channels are not replayed.

Native and web projections deduplicate request IDs, preserve origin daemon and
session identity, and use authoritative attention counts. History pagination
preserves live cards. Mobile snapshots include pending actions. TUI clients receive
actions even without a prompt stream and queue concurrent dialogs; resolving a
card elsewhere sends no extra response or cancellation. Escape rejects a goal or
cancels a waiting question, and matching Idle clears its cancellation indicator.

Red regressions reproduced missing replay, duplicate native cards, wrong-session
resolution, inferred mobile counts, missing snapshot actions and question Escape
without cancellation. Passed full daemon checks: 34 unit, 6 concurrency, 23
end-to-end, 6 lifetime and 7 TCP tests. Shared core 38, mobile 31, real mobile iroh
2, TUI 271 plus 5 goldens, SDK 23 and web UI 123 pass, along with client/UI builds
and scoped clippy. Swift bindings match current host metadata; handwritten Swift
parses. Matching device/simulator archives and application tests remain in the
final mobile gate. Next work is operational project isolation.

# 2026-10-03 — Execute tools in the session's project

Session builders now pass the operational cwd through tools, plans, templates,
permission resolution, background jobs and persistent shells. Relative shell cwd
is resolved against the session project. Each session retains its own shell state.
Child discovery and execution inherit the project, workspace rules and permission
engine; ordinary, nested and workspace approvals reach the parent client.
Children inherit the configured classifier with independent caches, so a cached
decision for one project's command cannot authorize the same command elsewhere.
The missing shell_monitor interception now uses the agent's existing job path.

Ten project behavior regressions pass after reproducing wrong-project paths,
dropped child approvals and absent child classification. Passed agent 184,
permissions 73, subagents 14 unit plus 12 integration, and the full CLI suite
(165 unit, 1 version, 2 integration), with scoped all-target clippy.
The broader config backup test writes a sentinel into the real user config
directory and fails under sandbox restrictions; it was not granted access to
overwrite user state. Separate shell issues remain recorded for another pass:
newline-free output can merge the completion sentinel, and already-completed
jobs can miss their completion notification. Next work is saved session policy.

# 2026-10-03 — Restore effective session policy and todos

Sessions save complete effective model, provider, persona, thinking and permission
settings in an atomic policy sidecar. Resume uses saved settings ahead of changed
defaults and reloads todo dependency state. Malformed policy or todos produce a
visible error. Idle session listings also use the saved model and provider.
Setting changes serialize with agent updates; failed persistence restores owned
and shared prompt state. Persona pins resolve before acknowledgement, bare pins
inherit the current provider, and clearing a persona survives reload.

Model switches refresh capabilities, pricing, context, default thinking, rendered
project prompts and child runners. Changed identities detach prompt caches while
preserving shared skill/template handles. Explicit thinking off retains required
model-specific disable payloads.

Behavior regressions reproduced lost settings/todos, failed pin acknowledgement,
lost concurrent updates, stale caches/prompts/child providers and persistence
rollback errors. Policy tests 11, session 11 unit plus 7 integration, CLI policy 6,
setup 22 and agent 185 pass. Full daemon checks passed 44 unit, 6 concurrency,
23 end-to-end, 6 lifetime and 7 TCP tests before the final bare-pin regression;
the updated policy suite passes. Full CLI passed 172 unit and 3 integration tests.
Scoped all-target clippy, format and diff checks pass. Next work is final native
reconnect and delivery feedback.

# 2026-10-03 — Recover native connections and show task outcomes

Mobile owns and cancels connection tasks, separates requested from confirmed
attachments and rejects commands queued for an obsolete connection/session.
Offline submissions retain the composer and do not create phantom messages.
Accepted submissions reserve their daemon/session until acknowledgement, closing
the double-send window without inventing Running activity. Delivery failures and
reconnect reset that reservation. History and deltas retain their original session.
The redundant compatibility history conversion was removed; canonical state is
projected once.

Native desktop retains completion/failure outcomes for background conversations,
marks unseen completions in the rail and shows the correct session's failure with
retry even after a partial assistant response. Activity and metadata stay
authoritative. iOS routes action navigation and replies to the origin daemon and
session, and clears input only after successful enqueue.

Regression tests reproduced offline/stale delivery, history leakage, lost
background outcomes, partial-turn retry and duplicate submissions before Running.
Mobile 41, real iroh reconnect 3, desktop 122, shared core 38 and UI model 12 pass.
Matching host, device and simulator libraries, generated bindings and XCFramework
were rebuilt; actual iOS 31 tests pass with no skipped tests. Scoped clippy passes.
The three independent code review lenses found the submission race now fixed and
redundant history work now removed; no other required findings remain.
Next work is native browser ownership/readiness/pumping and daemon-backed fresh
review. Actual CEF focus, bounds and rendering still require an unlocked Mac.

# 2026-10-03 — Fresh daemon workspace diff loading

Added a serializable diff model and fresh git workspace reader for daemon-owned
review. The reader captures one HEAD baseline, includes untracked files, follows
rename sources, and handles nested workspace paths, literal pathspec characters,
symlinks and gitlinks. Repository/object failures stay visible instead of looking
like an empty or added-file diff.

File reads and git stdout are bounded at 8 MiB. A shared 32 MiB work budget stops
large collections and bounds line/hunk allocation before computing diffs; the
wire response has its own smaller limit in the following native schema chunk.
The former path-list loader remains while the existing native caller is migrated.

Verified 16 real-repository/model tests and strict all-target mew-diff clippy.
Regressions first reproduced aggregate loading past its budget, dense newline
allocation and unbounded git output, then passed with bounded loading. No new
review UI is claimed by this prerequisite chunk.

# 2026-10-03 — Native browser leases and daemon review contract

Replaced the daemon's process-wide browser flag with a shared, revocable page
lease for each session. Only a confirmed local desktop connection can register
its explicit CDP endpoint, target and page generation. Registration becomes
available after binding; replacement, failed preparation, unregister, session
deletion and disconnect release the lease and retained runtime. Queued commands
keep their original generation and cannot move to another page.

Both browser wire commands and agent tools use the same runner. It requires
agent-browser 0.34 or newer, pins the exact target, preserves snapshot references,
and passes navigation/interaction data through the CLI's JSON batch input.
Literal flags remain literal page data. Close targets the actual CDP page;
cancelled processes and screenshot files are cleaned up. Named CLI connections
are disconnected on release and have an idle timeout for abrupt daemon exit.

Protocol revision 2 includes browser registration and identified session-diff
requests/responses together. Review reads the requested daemon workspace and
replies only to its requester; oversized/error responses retain both IDs.
Workspace change events retain session origin and observe HEAD/index changes,
including linked worktrees and external commits without a file rewrite. Previous
native protocol revisions are rejected before session commands. Extension wire
revision remains 1.

Verified real Chrome and daemon WebSocket fixtures, all seven browser actions,
reserved input text, same-URL page isolation, reference retention, replacement,
cancellation and weak runtime release. Final daemon/iroh integration gate passed
104 tests, with the manual browser fixture separately executed. Native core 41,
protocol 115, local transport and supervisor compatibility gates passed. Matching
mobile archives/bindings and all 31 iOS tests passed; SDK 23 and web UI 123 tests
and both builds passed. Scoped strict clippy, formatting, architecture and theme
checks passed. Native surface/UI integration follows as its own chunk.

# 2026-10-03 — Retained native conversation browser pages

The native portal retains an actual CEF page for each confirmed local conversation,
with immutable connection/session/generation callbacks and exact target readiness.
Switching conversations or hiding the panel preserves DOM state. One retained
GPUI main-thread pump serves the CEF runtime until app exit; the unused pump
callback and portal timer thread are removed. Unchanged renders no longer toggle
native visibility. Navigation arriving before page creation is applied afterward.

CEF target information comes from the page's own DevTools observer. Explicit
close callbacks leave generation-safe tombstones and release the daemon lease;
retry recreates only the selected owner's page. Ordinary HTTP(S) popup targets
navigate the owned page rather than reusing its client for a second browser.
Empty script-created popups requiring later window control remain unsupported.
The matched Alloy embedding has no default DevTools popup entry point.

Packaging includes the compatible standalone browser CLI. Repeated packaging
first replaces executable inodes, avoiding a reproduced macOS cached-signature
failure where an in-place copied browser binary was killed with exit 137. The
freshly packaged binary reports 0.34.0 and passes the real browser/daemon fixtures.

Verified native browser-host 9, CEF callback/lifecycle 8 and full desktop 129 tests,
strict all-target native clippy, formatting and architecture checks. Built the
actual macOS desktop, daemon and CEF helper and packaged the debug app with valid
bundle metadata and runtime assets. Browser methods are extracted into the
consumed shell/browser.rs module. The protocol/runtime foundation is e151238.

Live focus, bounds and rendering remain unverified. Automatic approval review
rejected launching the locally built app as software from an unrecognized source;
explicit launch confirmation was requested. A separate fixture app/config/session
store/browser cache is prepared for that check, without changing installed apps.

# 2026-10-03 — Native review uses fresh daemon diffs

The Changes panel requests current diffs from its attached daemon session, including
untracked files and edits outside a run. Removed the local HEAD worker and the
path/count signature cache. Pending requests coalesce invalidations; completed
payloads move into the panel only when both session and request IDs match. Late
responses, stale errors and previous attachments cannot replace the current view.

Visible Local/Changes views own workspace watches. Worktree and git-baseline
changes refresh review; reopening, reattaching and terminal activity also refresh
it. Directory-list responses remain separate from filesystem invalidations. File
rows and counts come from the accepted diff payload, and failures keep their
actual detail. Removed the obsolete public path-list diff loader, retaining its
path-safety, object-failure and symlink regressions on the consumed reader/helpers.

Verified the full native desktop suite (129), diff suite (16), eight real daemon
review/watcher tests, six watcher regressions and native all-target clippy. The
final daemon/iroh gate passed 104 tests; SDK/web tests and builds, generated themes,
formatting and architecture checks passed. Rebuilt and packaged the final native
source with the compatible standalone browser executable. Normal commit hooks
remain enabled. Review/control expansion, broader client parity, MCP/plugin
startup and larger task-navigation design stay in the previously triaged queue.

Live native visual testing still awaits explicit app-launch confirmation after
its automatic approval rejection. No focus, bounds or native rendering proof is
claimed by the source and integration gates.

### 2026-10-03: native task navigation and direct review

Added All, Running and Attention sidebar views with live counts from the existing
conversation projection. Running excludes tasks waiting for input; Attention
includes pending requests, idle failures and unseen completions. Filtered views
show every match across projects, including archived tasks with pending work,
without changing saved collapse preferences or the recent-task cap in All.
Search intersects the selected view. Filtered/search workspace headers have no
collapse control, so clicks cannot silently alter the saved All layout.

The attached conversation has a direct Review changes action that selects the
existing daemon-backed Changes panel and requests fresh review. Opening review
or the workbench folds the sidebar when needed to preserve the chat's minimum
width; an impossible review layout reports an error without altering layout.
Navigation leaves completion acknowledgement with the confirmed attachment.

Verified 135 native tests, strict all-target native clippy, formatting,
architecture and generated-theme checks. Read-only breaker/simplifier review
caught the ineffective filtered collapse control; its behavior is now covered.
Live rendering and interaction QA remain pending the previously requested
explicit launch confirmation. Task-owned draft/submission correctness follows
as a separate change.

### 2026-10-03: conversation-owned native drafts

Native text and attachments now move with their conversation and connection
profile. Switching tasks restores that task's draft and resets the transient
prompt-history recall stash. Startup attachment uses the same navigation path;
entering a draft or opening the file chooser preserves the new-task intent.
Closing the final tab keeps an unbound composer even when the daemon still has
its previous attachment and publishes background metadata. Explicit native
selection controls projection; daemon activity still populates the task list.
Reconnect retains the selected draft, and navigation cancels deferred model
choices from the previous task.

Verified 143 native tests, seven focused draft regressions, the real core/model
unbound-selection trace, strict native all-target clippy and formatting. Source
review found and verified the startup owner, last-tab metadata and recall-stash
fixes. An earlier non-escalated native run hit the loopback sandbox restriction;
the final escalated suite passed. Deferred prompt submission and attachment
acknowledgement ordering remain the next separate chunk.

### 2026-10-04: native attachment ordering and safe submission

Native attachment and creation now share one in-flight request. Navigation
retains its desired conversation and coalesces further switches until the
current acknowledgement arrives. Creation replies bind to their original draft;
navigation cancels automatic submission. An initial prompt stays visible until
the created task is confirmed, and edits or file selection cancel its automatic
send. Existing tasks still attaching require an explicit resubmit. A closed
local command queue preserves exact text, files and prompt history. Queue
acceptance does not guarantee daemon receipt.

Replaced client event batches are rejected before shell or browser mutation.
An ambiguous daemon error requires client reconnection; later replies and tab
navigation retain that recovery action. Retry preserves a live app-owned daemon,
reaps an exited child and remains retryable after a failed relaunch.

Verified all 153 native tests and 11 supervisor tests, strict all-target native
and supervisor clippy, formatting, architecture and generated themes. Tests use
real command queues, core event projection, child processes and loopback protocol
probes. Breaker, simplifier and operator source review caught recovery visibility
and retry routing gaps; final rechecks found no remaining required findings.
Live native interaction QA still requires the earlier explicit launch approval.

### 2026-10-04: native submission feedback

A rejected new-task request keeps its queue failure message and draft. Accepted
prompt submission clears provisional attachment feedback, and a closed command
sender offers client reconnection. Initial-prompt snapshots are confined to new
task submission. Verified all 154 native tests, nine focused request/submission
tests, strict all-target clippy and formatting. The feedback tests use real
accepted and closed queues; source review confirmed the render and submit routes.

### 2026-10-06: review subagent workspace access coverage

Added an integration test for built-in plan-reviewer and project code-reviewer
subagents launched through subagent_start. Both receive read-only file tools
and successfully discover, search and read source files in their parent
session's project without requesting workspace permission. The test uses real
tools and temporary projects, with scripted responses at the provider boundary.

Verified all 12 session-project setup tests. The reported review access failure
was not reproduced on this branch; the agent name and failure message are still
needed to distinguish a custom tool configuration from a path or permission
failure.

### 2026-10-06: complete TUI session resumption

TUI attachment now receives every history page instead of only the newest 24
messages. History comes from the persisted transcript with current in-memory
message updates, preserving turns removed from model context by compaction.
Desktop attachment keeps cursor-based pagination. TUI page handling rejects
other sessions, follows the latest message on resume and preserves a manually
scrolled viewport when older messages arrive alongside new tail content.

History-read failures remain visible without an active prompt, and attachment
still replays pending permission requests after a read failure. Added real
loopback client and daemon tests across empty, single-page and multi-page
histories, compaction, active/reloaded sessions and error handling, plus TUI
reducer and rendered-scroll regressions. Verified 383 daemon and TUI tests,
with one existing Chrome-dependent test ignored; strict all-target clippy for
mew, daemon and TUI, formatting, architecture and generated-theme checks passed.
The review investigation also passed all 212 agent and subagent tests.

### 2026-10-06: traced the reported reviewer access failure

Located the report in the streamplace latency-branch review session. The parent
launched all three review lenses as the built-in researcher and reported denied
reads for the repository, staged diffs and lens instructions. No custom
researcher definition was found. The historical runner did not inherit workspace
roots or forward permission requests, which explains that denial pattern; commit
3a22b63 already fixed both on October 3. The installed ~/.cargo/bin/mew executable
is dated September 29, pointing to an older runtime. Its daemon status reports no
active process, so the recorded session's actual executable remains unconfirmed.

Extended the existing real-file review regression to cover researcher as well
as plan-reviewer and project code-reviewer. Verified all 12 session-workspace
tests, including child permission forwarding for files outside the project.

### 2026-10-10: TUI composer visibility and cursor geometry

Queued follow-ups and history/paste prompts have reserved rows. Long drafts
keep the edited row visible through movement, recall, clicks and resize. The
editor and renderer share borrowed grapheme-aware rows, fixing odd-width CJK,
joined emoji, combining marks and exact-wrap boundaries. A glyph wider than a
one-cell text column has a visible replacement without modifying submitted
input. Narrow Ctrl+R searches keep their query caret inside the terminal.

Verified all 14 composer behavior tests with red/green regressions, all 309 TUI
tests including the doc test, strict all-target TUI clippy and the CLI build.
Source review caught the odd-width wrapping mismatch; the shared row geometry
resolved it. Headless captures confirmed the long-draft viewport.

### 2026-10-10: opaque TUI surfaces and contextual pickers

Modals and autocomplete use the raised panel overlay token, backed by each
theme's popover. Default dark and light popovers differ from the canvas. The
full frame is painted, tool half-block edges inherit the conversation surface,
and question slots and toast padding no longer expose terminal background.

Centered pickers identify their purpose, retain navigation hints during search,
and explain empty results without clearing the query. Short layouts keep an
item row visible; tiny layouts never place the picker caret outside the frame.
Verified five surface tests and five picker behavior tests, the 309-test TUI
gate, strict all-target clippy, CLI build, architecture and generated themes.
Reviewed headless captures and resolved the tiny-caret regression before commit.

### 2026-10-10: reachable TUI help and task-flow assessment

Help now scrolls with arrows, page keys, Home/End and the mouse wheel. Its
footer stays visible, resizing clamps the viewport, reopening starts at the
top, and narrow layouts retain the close hint. Key labels no longer run into
their descriptions. Help uses the same raised surface as the other overlays.

Verified four help behavior tests at 24/40/80/160 columns, all 309 TUI tests,
strict all-target clippy, CLI build, formatting, architecture and theme codegen.
Breaker, simplifier and operator rechecks found no required issues after fixes.
Normal commit hooks also passed workspace clippy; its existing dependency
future-compatibility notices remain unrelated to this pass.

Recorded the independent task-flow/rendering assessment and design context.
Remaining priorities are conversation-owned follow-ups, persistent shared task
observation and recovery, confirmed project context, attention navigation and
review. The shared-client-core versus existing-adapter choice remains pending;
no architecture migration or live native interaction was performed.

### 2026-10-10: TUI popover and activity rework

Centered pickers now show one row per choice and separate selected details in a
page-scrollable viewport. Search follows the Unicode caret, selection fills its
row, narrow layouts retain actions, and the thinking budget track uses actual
zero-based mouse coordinates. Search undo/redo resets details even when query
length does not change.

Permission, persona and goal dialogs use content-based sizing and pinned
decisions. Long and multiline bodies remain reachable through keys and the
wheel, resizing preserves/clamps offsets, and close hints fit narrow terminals.
The goal editor shares the composer's visual rows, reserves its insertion caret,
and owns pasted text and undo without touching the conversation draft.

Inline autocomplete measures the space actually drawn, including the clipped
landing screen. Its heading, completion keys and full selected row stay useful
through scrolling and resizing. Truncation keeps grapheme clusters whole.

The sidebar appears from 112 columns and leads with current work, waiting,
retrying or stopping state. Successful/cancelled work leaves the activity view
immediately; recent failures retain their reason for the configured TTL. Todos
and goals keep their authoritative records. Remaining/blocked counts, independent
scrolling, accurate header hit rows and clean restarts replace stale clutter.
Secondary environment and companion sections respect saved expansion choices.

Verified 343 TUI tests, strict all-target TUI clippy, CLI build, architecture and
theme checks. Headless captures covered 24/30/40/80/120 columns. Independent source
reviews caught full-row caret and equal-length undo cases; regressions pass.
Buffer and raster pixel checks confirmed selection colors. Shared transport
migration, passive cross-client observation and live native QA remain pending.

### 2026-10-10: authoritative todo edits and attachment snapshots

Todo edits now carry the session, request and expected original task. The daemon
preserves IDs/dependencies, rejects stale edits and invalid completions, persists
atomically, and acknowledges the saved list. Tool saves and publication share the
canonical todo lock so older snapshots cannot overwrite or publish stale work.
Attaching or creating a session sends its current todo snapshot after readiness.
Idle todo updates also reach the daemon client's notification channel.

Verified 29 agent todo tests, 63 daemon library tests, four real WebSocket
regressions, protocol roundtrips, 26 TypeScript client tests and its build.
Relevant strict clippy passed; mobile/shared clients compile. Protocol revision
remains 2, with a bounded failure when an older daemon cannot confirm an edit.

### 2026-10-10: visible pasted prompts and question decisions

The composer shares its layout with mouse hit testing and gives long drafts
priority on short landing screens. Paste normalizes line endings, inserts in one
undo step, and goes to the visible editor. Large-paste confirmation counts
characters and preserves command mode. Read-only popovers hide the chat caret.

Questions follow the Unicode answer caret, preserve full multiline answers,
and reserve the answer and cancel rows under long prompts/choices. Review pins
submit/cancel below clipped previews. The allow-tool panel is opaque and raised
without an extra outline.

Verified 14 paste regressions, existing question and surface tests, and the full
382-test TUI suite. Workspace strict clippy, CLI build and architecture checks
passed. Deterministic captures were retaken at 128 columns by 40 rows, producing
1280 by 800 images with normal terminal text.

### 2026-10-10: inspectable activity and editable todos

Sidebar task, subagent and job rows open session-owned detail views. `/todo`,
`/agents` and `/jobs` provide keyboard access at every width. Completed activity
leaves the sidebar while its open viewer retains the outcome. Details use actual
received progress, command, timing and failure data; unavailable/session-changed
states are explicit. Mouse hits follow visible wrapped rows and scrolling.

The todo browser includes finished records and edits description/status against
the expected original task. Save acknowledgment replaces canonical state;
errors retain the draft. Unicode/multiline editing, undo, caret scrolling,
status/save hints and visible-row selection work on narrow terminals. Permission
and question interruptions preserve edits. Idle todo notifications refresh the
list, and confirmed attachment clears the old session's sidebar work.

Verified 17 todo regressions, eight activity regressions and 22 runtime dispatch
tests. The full 382-test TUI suite, strict workspace/all-target TUI clippy, CLI
build, architecture and generated-theme checks pass. Independent reviews covered
backend publication and editor interruption/session ownership. The 16-view local
screenshot gallery is notes/capture/tui-20261010/index.html at 1280 by 800 pixels.
Shared transport migration and live native cross-client QA remain pending.

### 2026-10-10: subagent event delivery and durable tool traces

The current subagent_start event pump forwards child tool events, progress and
permission requests instead of dropping them. Permission replies retain their
original channels. Child text is scoped to the subagent rather than an unmatched
parent tool ID. Completed, denied and aborted tool states are recorded as
assistant revisions; session readers keep the latest revision at its original
position so resuming does not duplicate messages.

An explicit exit_tool now ends the child turn after recording its final tool
state and result. The runner drains that turn before reporting completion,
avoiding an extra provider request and a final-trace race. Orphan recovery uses
the recorded exit result. Verified 192 agent tests, 19 session tests and strict
all-target clippy. Real tools and temporary files exercised permission decisions
and saved results. Parent/child mailboxes and worker resume remain absent.

### 2026-10-10: scoped child transcript reads

The daemon exposes read-only child history requests scoped to the attached
parent, child and request ID. Parent and child metadata must agree on membership;
child IDs are validated before path access. The reader supports the runtime's
bare-ULID parent storage and checked external daemon-ID records, ignores only an
incomplete trailing append, and rejects malformed complete records. Replies go
only to the requesting connection, including during an active parent prompt.

Verified protocol roundtrips, read scopes, two real WebSocket regressions, 64
daemon library tests and 27 TypeScript client tests/build. Mobile/shared clients
compile and scoped strict clippy passes. Reads do not wait for the turn lock or
switch attachment. Older daemons fail through the viewer's bounded timeout.

### 2026-10-10: borderless subagent conversation viewer

Activity panels keep their raised color without an extra outline. Subagent
details include the recorded assignment, child messages, available reasoning,
tool arguments, results and errors. Running views refresh saved turns every two
seconds; repeated refresh presses coalesce behind one request. Errors/timeouts
retain the last snapshot and allow explicit retry. Replies must match session,
child and request, and an old child's completion cannot finish a replacement.

Trace wrapping is cached across frames and rebuilt for new records or width.
Refresh preserves scroll; narrow layouts retain refresh/close hints. The real
TUI drain now routes wheel bursts to the visible editor/view. Daemon capture
Enter dispatches the visible action and quiet turns process trace notifications
without needing another agent event.

Verified 17 activity tests and the full 391-test TUI suite, 22 dispatch tests,
seven real daemon-capture tests, workspace/all-target TUI strict clippy, CLI
build, architecture and generated-theme checks. The gallery's subagent and job
views were retaken at 1280 by 800 pixels. Recorded-turn viewing does not provide
a parent/child mailbox or restore missing outputs in older transcripts.

### 2026-10-10: adaptive picker height and wheel routing

Inline command/reference choices grow to three fifths of the terminal when
needed, preserving composer/status space and shrinking for fewer matches.
Landing autocomplete clips above the anchored input. Centered pickers use their
available content budget instead of stopping at eight rows; selected details
and navigation remain reserved. Existing proportional scrollbars indicate
overflow and reach both ends. Wheel input over slash choices now navigates
those choices instead of scrolling the conversation underneath.

Verified five new behavior regressions and the full 396-test TUI suite,
all-target TUI strict clippy, CLI build, architecture and generated-theme checks.
Three independent review lenses found no required issues. The screenshot
gallery includes expanded commands, overflow at the end, file references,
short results, landing suggestions and a short terminal. Desktop captures
remain 1280 by 800 pixels. Live interaction remains pending.

### 2026-10-10: shared question data and option descriptions

Question and option data live in the shared message crate so subagent runners
can carry them without depending on the agent runtime. Existing agent imports
continue to work. The actual question tool retains option descriptions,
including Unicode and multiple lines, while absent descriptions remain empty.
Selected and freeform answers keep their existing result format.

Verified the new real-tool regression failing on the prior description loss and
passing after the fix. An isolated staged snapshot passed all 193 agent tests,
strict agent/message clippy, and CLI, daemon, mobile and shared-core compilation.

### 2026-10-10: rendered mouse geometry and picker interactions

Terminal mouse coordinates stay zero-based and hit testing uses the visible
chat, choice rows, detail viewport and scrollbar thumbs from each frame.
Wrapped reasoning headers keep subsequent selection rows aligned. Picker
clicks select visible choices, wheels stay local to the list or details under
the pointer, and scrollbar track paging and thumb dragging reach both ends.
Resizing clears stale hits; modal ownership and release end prior grabs.

Verified 17 actual-frame mouse regressions, rendered budget and picker wheel
fixtures, related picker, autocomplete and activity behavior tests, and strict
all-target TUI clippy. The tests cover narrow and resized terminals, Unicode,
wrapped text, sidebar widths, landing and chat composers, and modal ownership.

### 2026-10-10: scoped submissions and retained daemon activity

Wire revision 3 accepts prompts with explicit session and request identities.
Duplicate submissions return their existing receipt, and reconnects can query
the original session before deciding whether to retry. Busy sessions reject
without echoing the draft. Cancellation is registered before acceptance and
agent locking; cancelled accepted input persists without requesting a provider
or generating a title. Follow-ups wait for turn bookkeeping, while optional
title generation releases that turn's lock. Receipts remain runtime metadata.

Session attachment restores authoritative subagent and shell-job activity,
including child identity, current status and missed completions. Snapshot
publication is serialized with activity updates. The wire also retains optional
child-question source data and an explicit close flag, with legacy constructor
and match compatibility and TypeScript event forwarding.

Verified the isolated commit snapshot: 194 agent tests, 73 daemon tests, 122
protocol tests and 29 TypeScript client tests passed. One existing daemon browser
test requires Chrome and remains ignored. Formatting and all-target daemon,
mobile, shared-core and UI-model compilation passed with a separate build target.

### 2026-10-10: shared client activity and error ownership

The shared client retains shell jobs, provider retry status, task child identity,
request-scoped todo/history replies and authoritative activity replacements.
Typed events preserve exact prompt provenance and part updates. Turn errors
carry their session identity; command errors keep their existing connection
semantics. Session lists keep latest activity order and attention counts even
when attention arrives before the list. Background failures stay unread until
their session is viewed. Display metadata snapshots omit accumulated transcript
and streaming text while retaining their session's activity.

The engine coalesces pending session-list refreshes, requests fresh catalog data
after confirmed attachment and refreshes lists on turn and metadata changes.
Failed prompt sends no longer create optimistic history. Native activity
snapshots trigger the existing session projection, with minimal raw mobile
constructor compatibility for the shared question-source field.

An isolated commit snapshot passed all 66 shared-core tests, 12 UI-model tests,
formatting and strict all-target shared-core, UI-model and mobile clippy. The
native activity snapshot projection regression passed with the installed CEF
SDK. Thirteen actor tests passed separately, including real daemon offscreen
conversation and completed-turn ordering against persisted metadata.

### 2026-10-10: persistent terminal conversations and child questions

The TUI and daemon capture now use one persistent shared-core client and typed
commands. Confirmed conversations own their drafts, queued follow-ups, undo
history and workspace discovery. Prompt presentation waits for exact acceptance
and user-message provenance. Reconnect restores activity and pending questions,
checks uncertain receipts without resubmission, and keeps transport failures
visible. Passive updates use canonical history with incremental display parts.

Conversation links and notifications show current work and unread outcomes,
retain archived recovery, and use authoritative activity order. Conversation and
project details format the daemon's millisecond timestamps. Child questions keep
their actual owner through forwarding and reconnect; explicitly closing one
resolves its channel without cancelling the parent turn. Noninteractive handling
and the native answer constructor follow the same protocol contract.

Verified an isolated foundation snapshot with its own build target: 13 persistent
client tests, 27 dispatch tests and 52 client/draft/navigation/todo tests passed.
The real daemon regression checks offscreen discovery, completed-turn order and
project catalog timestamps against persisted metadata. Formatting and strict
all-target CLI/TUI clippy passed. The complete current TUI pass also passed 461
tests across 18 targets, with architecture and generated-theme checks green.

### 2026-10-10: child question ownership across native clients

Native desktop, mobile and browser question prompts retain the worker name and
child identity. Closing a child question sends its request's explicit close flag;
the parent turn and unrelated input requests remain pending. Mobile snapshots
restore the same source data after reconnect. Browser activity snapshots replace
stale task and job state only for the confirmed conversation.

Verified the mobile replay/close regression with a real endpoint, all 125 web UI
tests and its production build, and all 154 native desktop tests across the suite
and the socket test's permitted rerun. Rebuilt matching iOS device, simulator and
host libraries; regenerated bindings matched the prepared changes byte for byte.
All 32 AppStore tests passed on iPhone 17 with iOS 26.4, including child ownership
and preserving the parent request when closing the child question.

### 2026-10-10: bounded job output and idle completion

Job output reads preserve UTF-8 byte offsets, session and request identity, and
copy at most 64 KiB per response. Shell completion waits for final output with a
one-second reader drain bound, reports incomplete output explicitly, and retains
nonzero exit codes while presenting failed jobs as failed. Idle sessions publish
job completion and preserve the full command through status updates and replay.
Weak completion observers stop on session teardown. Detached runtimes retain live
jobs, while reattached clients stop obsolete reapers. Ownership confirmation now
precedes implicit activity for new and attached conversations.

Verified six real shell regressions, the chunk wire roundtrip and all 30 client
tests. The isolated backend candidate passed the full daemon suite, including
real idle success/cancellation/exit-7, reconnect, reaper and attach-order tests,
and compiled the CLI and mobile client without the pending frontend changes.

### 2026-10-10: full output and session review in the terminal companion

The activity panel now opens full background-job output, canonical tool
arguments/results/errors and workspace diffs. /tools selects recorded tool calls;
/review and /diff request changes from the confirmed conversation's workspace.
Chunk replies, errors and review invalidation stay bound to their session and
request. Long output scrolls beyond 65,535 rows, Unicode chunk boundaries continue
without delay, and empty polls preserve the cached rendering while refreshing
status. The existing composer draft and conversation history remain intact.

Verified the exact isolated frontend candidate with eight viewer tests, 19 client
projection tests, 29 dispatch tests, two shared output-event tests, the actual
frame/cache regression and command registry parity. The complete current TUI
suite passed all 462 tests across 18 targets; renderer captures are 1280 by 800.

### 2026-10-10: acknowledged prompts and scoped child questions

This foundation checkpoint predates the later native and iOS verification.

Wire revision 3 adds explicit session/request identities and acceptance receipts
for prompt submissions. Duplicate IDs return the original result, reconnects can
query the original conversation, and an unknown receipt requires manual history
inspection. Busy sessions reject without echoing unsent text. Follow-ups wait for
finished turn bookkeeping, and automatic title generation releases the turn lock.
Receipts are runtime metadata and do not survive daemon restart or session reaping.

Child questions now retain their original answer channel, option descriptions,
and task/child identity through runner, daemon and every client. Closing a child
question preserves parent actions; cancelling a waiting child persists its tool
result and resolves matching pending cards. Shared client state retains jobs,
retry waits, exact part updates, latest-active ordering and unread attention.

Verified the real runner regressions, 194 agent tests, 13 daemon request tests,
63 shared-core tests, protocol roundtrips, 28 TypeScript client tests and 124 web
UI tests. Strict workspace clippy, architecture and theme checks passed. Native
compilation used the installed CEF 150.0.11 SDK; regenerated Swift bindings, app
module and changed tests typechecked at the project's simulator target. Native
and mobile runtime interaction remain pending. UniFFI's emitted Swift/header
whitespace is preserved rather than rewriting unrelated generated lines.

### 2026-10-10: task-flow verification and screenshot gallery

The terminal companion now preserves conversation drafts and follow-ups, uses
confirmed project context, and exposes latest-active conversations through the
sidebar and attention bell. Full output and workspace review replies are
projected only into their matching session and request. The user-facing command
and shortcut documentation describes the new navigation and viewers; runtime
and protocol guidance follows the persistent client actor and scoped receipts.

Verified 462 TUI tests across 18 targets, architecture rules and generated theme
checks. Native desktop passed 154 tests across the regular run and an isolated
socket regression rerun. The web UI passed 125 tests and its production build.
The actual iOS simulator suite passed all 32 tests after rebuilding matching
Rust libraries and regenerating UniFFI bindings. Thirty renderer captures are
available in notes/capture/tui-20261010/index.html, including eight new task-flow,
output, review and child-question views at 1280 by 800 pixels. Captures use sample
state; paired live interaction remains pending.

### 2026-10-10: compact conversation states and picker chrome

Conversation rows in the picker and sidebar use one state icon and their title.
Quiet/read conversations use an empty circle, unread updates a filled circle,
questions a question mark, approvals an exclamation mark and running work a play
marker. Selected details retain project/time context, pending counts and failures,
including persisted failures without an error message. Repeated quiet-state,
unread and cost copy is removed from the conversation picker.

Centered pickers retain special actions and detail scrolling hints while omitting
the generic arrow/Enter/Escape navigation footer. Conversation choice counts and
the project picker's duplicate title footer are removed. Overflow fixtures now
use enough choices to exercise scrolling with the recovered space.

Observed the new icon, detail and footer regressions fail before their fixes.
All 467 TUI tests across 18 targets passed, with generated themes up to date.
Refreshed the eight task-flow captures and visually checked the conversation and
attention views at 1280 by 800 pixels. Updated command documentation with the
icon meanings; live interaction remains pending.

### 2026-10-10: project context on every conversation

Conversation pickers and the sidebar place project paths beneath each title,
with pending action counts and time aligned on the right. Home paths use `~/`
with component-safe boundaries; search accepts home aliases and absolute paths.
Unknown projects remain explicit. Shortened paths preserve their project suffix,
and selected details disclose clipped context without repeating ordinary rows.

Both lines route to their conversation. Picker offsets and scrollbar paging count
choices rather than physical rows, and resizing retains complete pairs where
space permits. Short terminals reserve scrollable context and failure details;
the scrolling hint follows the actual detail viewport. Selected context retains
the shared highlight with lighter typography than its title.

All 481 TUI tests across 18 targets passed, including path boundaries, Unicode,
project search, row clicks, sidebar scrolling, track paging and narrow details.
Generated themes are up to date. Refreshed eight desktop captures with several
projects and added a 400 by 320 pixel short-terminal view to the screenshot
gallery. Visually checked conversation, attention and narrow views using the
actual renderer with sample state; paired live interaction remains pending.

### 2026-10-10: shaded user messages and composer

User messages use an opaque full-width surface instead of a `>` prefix. The
composer uses the same `chat.user.background` token without its idle marker;
cursor layout, multiline editing and the active-turn spinner retain their
existing geometry. Attachments share the user surface, while guidance keeps its
steering arrow. Selection colors remain visible over user messages.

Wide glyphs now paint their covered cells with their leading cell's style so
message and selection backgrounds remain continuous in rendered frames. The new
theme token aliases `muted`, with palette overrides for Catppuccin Latte and
Tokyo Night to maintain at least 4.5:1 body-text contrast in every built-in theme.
Theme outputs were regenerated from the manifest and documentation updated.

All 486 TUI tests across 18 targets passed, including new surface, attachment,
guidance, wide-character selection and palette contrast checks. Refreshed the
text goldens and renderer captures, adding dark, light and short user-message
views to the gallery. Generated theme checks passed; live interaction remains
pending.

Follow-up found during capture: `/theme` replaces the theme without invalidating
transcript or markdown caches, which can retain colors from the previous theme.
This needs a separate pass; the capture fixture clears those caches explicitly.

### 2026-10-10: shared Unix input editing

The composer and inline reference picker now use the same editor as picker
filters, question answers, goals, todo drafts, history search and settings.
Line kills preserve other lines, word movement skips separators, Ctrl+W uses
whitespace boundaries, and movement/deletion/transpose preserve whole graphemes.
A shared twenty-entry kill ring supports Ctrl+Y yank and Alt+Y rotation;
consecutive kills combine without crossing fields. Undo remains local to each
field, and cursor movement separates typing groups without copying the buffer.

Ctrl+P/N recall composer history and navigate picker results; Ctrl+T transposes.
The palette uses Ctrl+Space, the bell Ctrl+Alt+N, reasoning Ctrl+Alt+T, and
conversation archive/pin actions Ctrl+Alt+A/P. Help, visible hints, the reasoning
golden and shortcut documentation match those bindings. Shift/Alt+Enter and
Ctrl+J insert newlines in multiline editors; modified Enter cannot accidentally
confirm filters or dialogs. Unknown modified characters do not become prompt
text, and modified digits cannot replace thinking budgets.

Regression fixes cover Unicode-whitespace Ctrl+W panics, inline-reference
Ctrl+D editing the wrong buffer, stale history-search cursors, settings caret
initialization and undo leaking between fields. Empty Ctrl+D keeps an active
turn open; Ctrl+X cannot trigger the unmodified child-cancellation shortcut.
All 531 TUI tests across 19 targets passed, including 45 added behavior tests;
focused clippy passed. Refreshed renderer captures and added three desktop and
narrow help images to the gallery. Live interaction remains pending.

### 2026-10-10: copy transcript text without terminal layout

Chat selection now copies source content bounds instead of padded screen rows.
Soft wraps join without adding spaces or newlines, including long Unicode words;
real paragraph breaks, code indentation and tool-output whitespace remain intact.
Partial and reversed selections exclude generated margins and surface fill.
List and quote continuations omit repeated display prefixes, and redundant blank
separators do not add extra copy breaks.

The markdown renderer records copy bounds and break provenance while rendering,
including pending blocks and incremental caches, without rendering a second time.
Existing rendering APIs remain available, and visual goldens are unchanged.
All 541 TUI tests across 20 targets and 42 markdown-renderer tests passed, with
22 new regression tests covering copy content, streaming, resizing and mouse
release. Strict checks passed for both crates. Rendered tables retain their grid
formatting and interior column spacing. Live interaction remains pending.

### 2026-10-10: remove the composer prompt gutter

The composer no longer reserves two columns for the removed prompt marker.
Text retains one cell of surface padding, and the streaming spinner uses that
padding without moving the draft. Rendering, wrapping, mouse positioning and
vertical keyboard movement all use the same input layout width.

All 543 TUI tests across 20 targets passed, including landing/chat alignment
across idle and streaming states, the recovered wrap space, Unicode boundaries,
one-column input, queued drafts and resizing. Existing visual goldens passed.
Refreshed renderer captures and inspected desktop and short composer views.
Live interaction remains pending.

### 2026-10-11: expose authoritative turn outcomes to presentation clients

The shared client reducer emits session-scoped completion and failure events,
including for the attached conversation. Presentation clients can distinguish
attachment from actually viewing a result without changing the existing unread
behavior used by other frontends. Authoritative failure details retain precedence;
permission and question alerts do not become turn outcomes.

All 72 client-core tests passed, including outcome delivery, failure-detail
reconciliation and existing activity parity. Client-core Clippy passed with
warnings denied.

### 2026-10-11: terminal-local conversations, attention and titles

Each TUI process keeps a confirmed list of conversations open in its window.
A single view stays quiet; multiple views expose an Open here sidebar and picker.
Global history remains available through Tab. Ctrl+Alt+O opens the local list,
Ctrl+Alt+Left/Right switch views, Ctrl+Alt+Enter starts a conversation in the
current project, and Ctrl+Alt+W closes a view. Closing a background view leaves
daemon work running and retains its draft, attachments and queued follow-ups
within the TUI process. Closing the current view waits for its replacement to
attach successfully; closing the last view exits the frontend.

The bell counts only this window's conversations and separates work needing
input from successful unread results. Failures remain actionable until another
turn starts. Focus events acknowledge visible results at the latest transcript
position; overlays, scrollback and pending attached history prevent premature
acknowledgement. Terminals without focus reporting wait for actual interaction.
Raw notifications from other windows no longer create local toasts.

Terminal titles identify the current conversation, home-relative project and
work, question, approval, failure, unread or connection state. Background counts
include only views open here. Titles change only when their text changes;
control sequences and bidi controls are removed and Unicode titles remain
bounded without splitting graphemes. Help and shortcut documentation match.

All 564 TUI tests across 21 targets and 199 CLI tests across three targets passed.
A real daemon/WebSocket regression covers two independent windows, unfocused
completion and closing an accepted running turn without cancelling or losing
its persisted response. Strict Clippy, architecture, generated-theme and format
checks passed, and the CLI built. Inspected wide and narrow renderer captures
under /private/tmp/mew-window-ux-captures. Live terminal focus reporting and OSC
title display remain pending interactive verification.

### 2026-10-11: restore build prerequisites and native release packaging

CI, nightly and release builds install the pinned Zig 0.15.2 toolchain used by
Ghostty. Web checks run on Node 24, matching the TypeScript test runner and the
workspace engine requirement. Linux ARM CLI artifacts now build on a native
Ubuntu ARM runner, avoiding cross-target OpenSSL discovery. Intel macOS builds
use the supported macos-15-intel runner. Workspace Linux checks install the
terminal and native desktop link dependencies. Desktop releases install CMake,
Ninja and checksum-verified standalone agent-browser 0.34.0 assets for each
architecture before assembling the app.

Native packaging selects the CEF version pinned by cef-dll-sys, skips older
cached frameworks and rejects incompatible explicit overrides. The selected
SDK's credits stay inside the app; release archives use those bundled credits
and reject stale frameworks or missing notices. Five filesystem packaging
regressions and five workflow prerequisite checks cover these failure modes.
The companion-plugin example's unused placeholder and lint warnings were removed;
two behavior tests retain its seeded identities and one-time intro behavior.
Native build and archive prerequisites are documented in the CEF host README.

The release CLI, GPUI client and CEF helper built on ARM macOS. The assembled
app includes CEF 150.0.14, standalone agent-browser and five executable helper
bundles. ZIP and DMG exports are under target/release/dist. SHA256 hashes, ZIP
CRCs and notices, DMG checksum and read-only mounted app contents all passed.
The assets remain unsigned and unnotarized; nothing was installed or published.

The complete just ci gate passed: 2,463 Rust test cases across 133 targets,
30 web-client tests, format, strict Clippy, architecture, generated themes,
web production builds and the real daemon/bridge subprocess round trip. Four
existing Rust tests remain ignored. Targeted packaging and companion-example
Clippy checks also passed. GitHub Linux and Intel runner execution remains
pending a fresh remote workflow run; terminal focus and title live checks are
still separate from build verification.

### 2026-10-11: rerunnable TUI UX gallery and window snapshots

The ux_capture example renders 51 current UI states through the actual TUI
renderer and bundled rasterizer fonts. Fixture modules cover terminal-local
conversation navigation, scoped notifications, global history, activity and
trace viewers, todo and goal editors, approval and question dialogs, paste,
readline input, review and both dark and light user-message surfaces. Desktop
captures are 1280 by 800 pixels; narrow captures use actual smaller viewports.
The dated gallery and companion text frames are under the ignored directory
notes/capture/tui-20261011, preserving prior captures. The example and build
command are tracked and documented so a fresh checkout can regenerate them.

Four new checked-in goldens pin the quiet single-view layout, multiple local
views, scoped notification picker and global history. The related golden and
surface suites passed, and all TUI tests passed in the full CI gate. Targeted
example and golden Clippy checks passed. All PNG signatures, CRCs, decoded
streams and dimensions were verified; two gallery builds had identical image
hashes. Representative wide and narrow images were inspected, including the
permission surface and detailed subagent viewer. These captures use deterministic
sample state; live focus, title, input and real browser interaction checks remain
pending.

### 2026-10-11: validate the documentation site in CI

The orchestration assessment lacked Starlight's required title metadata, causing
an actual site build to fail while the Rust and web-client gates passed. Added
title and description frontmatter without changing the assessment text. GitHub
web CI and just ci now build the documentation site as well as the application
clients, covering schema validation for the repository docs symlink.

The site build reproduced the missing-title error before the fix, then passed
and produced 38 pages, search and sitemap. The new workflow regression failed
before the site-build step was added; all six workflow tests and targeted strict
Clippy now pass. Cloudflare's check exposes only a generic failure and its
dashboard requires login, so the exact remote failure is not yet confirmed.

### 2026-10-11: respect externally configured Zig caches

Both PR Rust jobs installed Zig successfully but then failed to find libsimdutf.a.
setup-zig sets both cache environment variables to the workspace cache, while
the vendored Ghostty build searched only the source checkout's default cache.
The build now passes an explicit Cargo-owned local cache directory to Zig and
searches that same directory for dependency archives. The global cache remains
shared for downloaded dependencies; target build artifacts stay scoped to
OUT_DIR. Cargo tracks the relevant Zig environment and the correct build.rs path.

A real fresh-source regression reproduced the exact missing-archive panic before
the fix, then installed all four static libraries and vt.h after it. Direct and
normal Cargo runs passed with externally configured local and global caches;
the external local cache was untouched. The opt-in native regression includes
run instructions and requires Zig, the pinned source checkout and a populated
global dependency cache. Changed source and test files passed strict Clippy and
format checks. The workspace Rust and JavaScript suites passed under the CI cache
configuration; a separate subprocess startup timeout is being diagnosed before
claiming a clean full gate.

### 2026-10-11: deterministic fake-daemon startup and subprocess diagnostics

The fake-provider daemon no longer loads real model catalogs before binding its
listener. Its provider and model list do not consume catalog data, so this removes
unnecessary network and cache work from the deterministic subprocess harness.
A cold-cache real-daemon regression failed first because catalog storage was
created, then passed without creating it after the fix.

Subprocess readiness now reports early child exit status and stderr. Logs use
owned temporary files so a timeout can report a still-running child's output
without waiting for inherited pipes to close. Real shell-child regressions cover
early exit and a live stalled process, alongside the actual daemon/bridge/WebSocket
round trip. No startup timeout was increased. The original local timeout's exact
cause was not captured by the old harness, so it is not attributed to a specific
permission or catalog failure.

All three subprocess tests, 12 daemon-policy/status tests and targeted strict
Clippy passed. The complete just ci gate then passed with both Zig cache variables
configured as in GitHub, including the new site build. The separate fresh-source
Ghostty regression also passed through Cargo. Remote checks will run after this
push; Cloudflare deployment diagnostics remain unavailable without dashboard
access if the new preview still fails.

Separate follow-up: the workspace ignores Cargo.lock, and CI resolved some newer
dependency versions than the local build. No dependency-locking policy was changed
in this fix.

### 2026-10-11: keep native window-handle imports platform-scoped

The next Ubuntu Rust job built Ghostty and CEF successfully, then exposed unused
window-handle imports in the desktop shell. Those types are consumed only by the
macOS parent-view helper. Moved the imports inside its existing macOS-gated
function, keeping the Linux shell free of unused platform names.

All 154 desktop tests and all-targets Clippy with warnings denied passed locally;
format and diff checks passed. The real lifecycle listener test required loopback
socket permission. Cloudflare deployment and web CI passed on the preceding
9ded149 commit; the scoped import fix will be verified in the next Rust CI run.

### 2026-10-11: stabilize boolean template output across MiniJinja versions

macOS CI reached tests and exposed a fresh dependency behavior change: MiniJinja
2.24 renders scalar booleans as True/False, while the local 2.21 resolution and
existing prompt templates use lowercase true/false. The shared renderer now
writes lowercase boolean literals directly and delegates other values to the
normal formatter. Context values remain typed booleans, preserving conditionals.
No dependency version was pinned and existing assertions were not relaxed.

The model-switch regression reproduced the exact initial persona prompt on 2.24
before the fix. Tests cover both boolean values, both predicate branches, valid
JSON-shaped authored templates, strings, numbers and explicit escaping. All 476
related prompt, agent and CLI tests and strict Clippy passed with 2.24. All 64
prompt tests and the original model-switch regression passed with 2.21; both
versions support the final direct-write API. Assertion diagnostics retain the
actual initial and switched prompts if this regresses.

The complete just ci gate passed with the fresh 2.24 local resolution and the
external Zig cache environment. Its ignored lockfile was backed up and now uses
2.24 for reproducible local checks against this CI failure. Source changes do not
alter the repository's dependency-locking policy. The preceding remote run passed
Clippy on both Rust platforms; the updated formatter will be checked after push.

### 2026-10-11: check existing shell paths by their canonical destination

Ubuntu CI exposed an unsafe lexical fallback in shell workspace checks. After an
existing path resolved outside the configured roots, the original path could
still be accepted because its prefix began inside a root. Removed that fallback;
existing paths and roots are compared by their canonical destinations.

Both parent-directory and outside-target symlink regressions failed locally
before the fix after canonicalizing their temporary fixture roots. All 130
configuration tests and all-targets strict Clippy passed. Coverage includes bash,
background and monitor commands, aliased workspace roots, and legitimate direct
files and in-workspace symlinks that must remain allowed. Missing-path policy is
unchanged.

Separate follow-up: the existing configuration backup test writes an unused
state.toml.test-original file beside the user's config. It does not change
state.toml, but its fixture should use isolated storage in a separate pass.

### 2026-10-11: make the desktop home-path fixture portable

macOS CI correctly displayed an absolute session path belonging to another user,
exposing a fixture that assumed HOME was /Users/natalie. The fixture now reads the
same HOME value as the path renderer and uses different session and workspace
paths, preserving the exact ~/code/mew assertion and proving cwd takes precedence.

The focused fixture and all 154 desktop tests passed. The complete just ci gate
passed with both path fixes: 2,472 Rust test executions, 30 web-client tests,
strict Clippy, formatting, architecture, generated themes, subprocess end-to-end
checks and the 38-page documentation build. Native checks used the existing
matching CEF 150.0.14 SDK. The next remote run will verify both platforms.

### 2026-10-14: refresh transcript colors when switching terminal themes

The /theme command now invalidates completed markdown and committed streaming
blocks and marks the full transcript stale. The next frame uses the selected
theme at the same terminal width, without waiting for another message. Drafts,
conversation content and the active markdown parser remain intact.

A real command-dispatch regression failed with cached dark colors before the
fix, then matched fresh light and dark renders for completed history and active
streaming. Theme persistence runs in a child process with isolated config storage
instead of modifying the test process's environment or the user's settings.
All 779 CLI/TUI test executions passed, including existing visual goldens. The
full just ci gate also passed, including strict Clippy, architecture, generated
themes, workspace tests, web builds, the real daemon/bridge subprocess checks
and the 38-page documentation build. Live terminal interaction is still pending.

### 2026-10-14: rebuild the terminal and native companion for live verification

Built the optimized CLI, GPUI app and CEF helper from merged main plus the theme
fix in the attached theme-cache-refresh worktree. The shared checkout's unrelated
plan-path edits were preserved and excluded from this build. The native bundle is
under that worktree's target/release/bundle/macos/mew.app.

The CLI reports mew 0.2.0; all three fresh executables are ARM64. Bundled daemon,
desktop and helper hashes match their release binaries. The standalone browser
helper reports 0.34.0 and matches the workflow's pinned SHA256. CEF reports
150.0.14.0, its bundled credits match the selected SDK, and all five helper app
executables and property lists passed verification. Build dependencies stayed in
task caches; global tools were not replaced. The app was not launched, leaving
focus, browser ownership and terminal interaction for the requested live pass.

### 2026-11-16: make Rust dependency resolution reproducible

The workspace now tracks Cargo.lock and CI uses locked resolution. This keeps
fff-search's debouncer on its compatible notify prerelease rather than picking
an incompatible newer prerelease in a clean checkout.

The locked workspace passed Clippy, and mew-tools tests passed, including its
search integration tests. Cargo metadata also verified the lockfile is current.

### 2026-11-16: provision the CEF SDK for CI

CI now downloads and verifies the CEF SDK matching the locked bindings before
building. This avoids the bundled downloader's outdated index size limit.

The actual Linux and macOS archives passed checksum and extraction checks; the
macOS SDK also built the CEF host with locked dependencies.

### 2026-11-16: fix Rust 1.100 clippy failures

The terminal chat renderer and desktop selection copier iterate over their rows
without indexing range loops, preserving the original ordering and bounds.

Workspace Clippy passed with Rust 1.100 and Zig 0.15.2. The expanded tool batch
rendering regression and all 154 desktop tests passed.

### 2026-11-16: avoid copying plugin executables in Unix tests

Unix plugin tests now link to the built sample executable instead of copying it
immediately before launch. This avoids opening each test executable for writing
while other test processes start, which can make Linux reject exec with ETXTBSY.

All 17 plugin integration and restart tests passed, including 24 concurrent
launches. A Linux container reproduced ETXTBSY with a held writable descriptor
and completed 1,600 concurrent launches through symbolic links.

### 2026-11-16: stabilize broker plugin test setup

Broker integration fixtures also link their built plugin executables on Unix,
including tests that load multiple plugins. The audit test checks that its
plugin started and looks for an entry from its own session.

The broker integration test compiled, and the two-plugin collision test passed.

### 2026-11-16: increase the default subagent time limit

Subagents now default to 600 seconds. Built-in agents inherit the configured
orchestration default, while explicit per-agent limits retain precedence. The
limit is checked after each provider message, so a stalled message can exceed it.

The mew-agent, mew-config and mew-subagents tests passed, including coverage for
the default and both override paths. The architecture check passed.

# 2026-11-16 — Return only the subagent's final result

The subagent runner previously concatenated text deltas from every assistant
message, including reasoning, when the child did not call `exit_tool`. It now
returns the last assistant message's text, while the explicit `exit_tool`
payload remains authoritative. The subagent prompt tells children to include
the complete result and requested JSON in that final message. Live progress
and the child transcript remain available separately.

Verified `cargo test -p mew-agent` (208 tests), `cargo test -p mew-prompts`
(64 tests), and `just arch-check`.

### 2026-11-16: verify empty subagent final responses

A partless final provider message reports an agent error rather than returning
an earlier progress message. The regression test exercises that sequence with
an actual subagent runner; all 211 mew-agent tests passed.

# 2026-11-16 — Hy thinking levels from models.dev

Read provider-specific Hy effort levels from models.dev for OpenCode and
OpenRouter when the request uses `reasoning_effort`. Keep provider identity
through the daemon and terminal pickers so identical model IDs do not share
levels. Explicit `none` disables thinking on the wire, and the default selects
an enabled level. Entries requiring an unknown toggle format remain unavailable.

Verified the catalog parsing regressions, OpenAI adapter off regression,
`mew-tui` library tests, daemon policy and reasoning-resolution tests,
`cargo check -p mew --bin mew --tests`, and `just arch-check`. No live provider
request was made. The generated local Cargo.lock needed notify 9.0.0-rc.4:
rc.9 is incompatible with fff-notify-debouncer-full 0.9.4.

### 2026-11-16: preserve provider-specific thinking on model switches

Thinking-level carryover now uses the destination provider's variants and
budget. Numeric budget resolution also selects that provider's range instead
of an unrelated model with the same id.

The catalog tests and thinking-resolution tests passed, including duplicate
model ids with different provider levels and budget ranges.

# 2026-11-16 — Cancel background shell process groups

Background shell cancellation killed only the `sh` leader and reported success
before it stopped. On Unix each job now runs in its own process group, and
cancellation kills that group and waits for the job to reach a terminal state.
The tool reports failures instead of emitting a false cancelled update. A child
that explicitly creates another process group or session can still outlive the
job; the bounded pipe drain reports incomplete output in that case.

Verified real subprocess and sibling-isolation regressions, immediate and
repeated cancellation, detached pipe handling, the `job_cancel` tool flow,
`cargo test -p mew-agent -p mew-daemon -p mew-tools`, and `just arch-check`.

### 2026-11-16: finish shell job cancellation during output drain

Shell jobs on Linux and macOS keep their leader waitable through the existing
bounded output drain, so cancellation can still stop the process group after
the shell exits. Cancellation also stops a leader that changes groups, handles
stopped groups, and leaves status and block timeouts responsive. If child
ownership is lost, the job reports failure without signalling the saved ID.

Verified the competing-reaper, post-exit, stopped-group, moved-leader, cleanup,
and timeout regressions with `cargo test --locked -p mew-agent --lib` (226
passing), `cargo clippy --locked -p mew-agent --all-targets -- -D warnings`,
and `just arch-check` on macOS.

### 2026-11-17: refresh agent guidance

Updated `AGENTS.md` for the native desktop workflow, locked CI dependencies,
provider-specific thinking, subagent results and time limits, and background
job cancellation. Verified the guidance against the implementation and CI,
checked Cargo metadata with `--locked`, and ran `just arch-check`.
### 2026-10-14: per-plan names and no CURRENT.md agent directives

Removed the active CURRENT.md instructions from the repository guidance and
built-in builder persona. The default plan location is now `plans/`: each
`write_plan` call creates a collision-safe two-word filename using resona,
returns its path, and `edit_plan` takes that path to revise any generated plan.
Explicit fixed plan paths retain their overwrite/edit behavior. Generated plan
paths are kept as references across context compaction.

Verified the plan-tool tests, workspace-scoped agent tests, mew-agent,
mew-config and prompt tests, formatting, architecture checks, and strict
Clippy for the changed Rust crates. The full workspace CI gate was not run.

### 2026-10-17: update pinned GPUI and preserve frame tracing

Updated gpui and gpui_platform from ae394f3d to upstream revision 322cd509.
Enabled GPUI's profiler feature and adapted the desktop frame probe to the
unified trace toggle and draw/present event collector. A regression test uses
real profiler events to verify draw durations, absent invalidation timestamps,
invalidation counts, presentation exclusion, and collection without duplicates.

The baseline passed all 154 desktop tests; the updated suite passes 155. The
native desktop build and full macOS just ci gate passed: 2,477 Rust test
executions, 30 JS tests, strict Clippy, formatting, architecture, generated
themes, subprocess end-to-end checks, and the 38-page documentation build.
An isolated native smoke test verified rendering, composer text entry, sidebar
mouse and keyboard actions, retained text, and actual 60-frame trace reports.

Native checks used the matching CEF SDK at target/cef-sdk. The first full gate
exhausted disk space during test compilation; removing only generated artifacts
created during this task and retrying with two compiler jobs completed the gate.
The existing block crate future-compatibility and web bundle-size warnings remain.


## 2026-10-17 - Ghostty 0.2.2 native API

Upgraded the safe terminal wrapper to exactly 0.2.2 and aligned the existing
vendored bindings and generator with its pinned Ghostty C revision. This takes
the upstream render-setter pointer fix instead of masking invalid dirty-state
values in the desktop. Unused Kitty graphics features remain disabled.

The native archive now includes its SIMD dependencies, so the build links the
single archive and preserves Cargo-scoped Zig outputs. Validation matched all
173 exported bindings to the native headers and passed the real external-cache
rebuild plus a linked, executed FFI probe. The production desktop build passed.


## 2026-10-17 - Native terminal input and projection

Restricted direct control bytes to single ASCII keys, retained named-key
modifiers, and made idle selection/theme changes invalidate and notify the
terminal. Ghostty now formats selections by terminal cells; projection retains
full Unicode clusters and consumes wide tails without shifting later columns.
Outside release ends selection without sending unrelated releases to the PTY.
The new wrapper owns callback stability, so the extra terminal box is removed.

All 15 terminal regressions passed, including dirty-state reset, Unicode and
wide-cell copy, cached-row reuse, real GPUI notification and outside release.
Native smoke also rendered Unicode PTY output and retained a composer draft
after dragging a terminal selection into another pane.


## 2026-10-17 - Cancellable desktop connection lifecycle

Client shutdown now cancels blocked WebSocket command writes. Supervisor retry
runs outside the GPUI foreground thread, preserves current drafts, ignores
obsolete profile/generation completions and prevents duplicate retries. Shared
child ownership lets quit synchronously kill and reap a daemon during startup
or before completion reaches the UI. Failed OS worker creation restores the
supervisor configuration for another attempt.

The 14 supervisor tests and eight desktop lifecycle tests passed with real
localhost handshakes, socket backpressure, subprocesses and an actual failed
thread creation followed by a successful retry. Existing daemons remain
attach-only. Tests explicitly permit external-thread wakeups in GPUI's harness.


## 2026-10-17 - Painted text geometry and wrapped composer sizing

Native IME range/caret bounds now reuse the focused shell field's painted
shaping, converting UTF-16 ranges and rejecting stale text or field geometry.
Caret placement before explicit newlines stays on its logical line. Composer
height counts visual wrapped rows before applying its existing height cap.

All ten composer tests passed, including actual paint-to-input-handler geometry
and a narrow paragraph that previously received 48px instead of 78px. Native
smoke verified Unicode paste, visible wrapped rows and retained drafts. Native
OS IME candidate UI has not been exercised; terminal IME remains unsupported.


## 2026-10-17 - Native failure feedback and quit shortcut

Deferred browser initialization now notifies before returning an unavailable
runtime or startup error. Expected missing-editor probes are silent. The native
Quit menu now registers Cmd-Q; GUI smoke found that the shortcut was absent.

Real GPUI/subprocess regressions cover visible browser failure notification and
quiet application discovery. The missing quit binding reproduced in the real
GPUI key map before the binding fix passed. An isolated fake-provider native
conversation streamed successfully and displayed the browser-unavailable state.


## 2026-10-17 - Isolated desktop CI configuration

The existing macOS default-config-path test now checks the actual resolver in
a subprocess without MEW_CONFIG_DIR or XDG_CONFIG_HOME overrides. This preserves
the default-path assertion while letting full CI isolate desktop settings and
sessions from the user's data. The prior assertion failed under the isolated
environment; the focused regression and full isolated CI gate then passed.


## 2026-10-17 - Mew-specific GPUI reference and project skill

Refreshed the active guides against GPUI revision
322cd509dcccaee1f6bc44725d270598ae8171ad and current desktop ownership, APIs and
verification paths. The gpui-desktop project skill routes to those maintained
guides, and AGENTS.md directs native desktop work through it. GPUI Community
Edition is a secondary example source; historical Zedra-only effects, mobile
presentations and HTTP devtools remain clearly separated from supported APIs.

The skill validator, an independent field/theme use-case check and all local
reference links passed. The full isolated macOS CI gate passed 2,511 Rust test
executions, 30 JS tests, strict workspace Clippy, architecture/generated-theme
checks, subprocess end-to-end checks and the 38-page documentation build. Final
checks additionally passed all 187 desktop tests, 14 supervisor tests, three
native ABI tests, strict Clippy across affected test targets and the native
production build. The external Zig-cache regression rebuilt the real library
and executed a statically linked FFI probe.

Isolated GUI smoke covered Unicode paste and PTY output, wrapped composer sizing,
fake-provider streaming, selection release into another pane, retained drafts,
visible browser unavailability and Cmd-Q from a focused field. Quit exited
cleanly without stopping the attach-only daemon; the disposable daemon and
app bundle were then removed. Full packaged CEF rendering and native OS IME
candidate UI were not exercised. The minimal temporary bundle initially found
a CEF framework without helper assets; the successful smoke explicitly selected
the unavailable-runtime path. Existing dependency/tooling build warnings remain.

Optional follow-ups are to measure settings theme discovery and shell/transcript
render reuse in a release build before changing their caching boundaries.

## 2026-10-17 - Packaged CEF pump and native editing ownership

The fully bundled macOS app reproduced a SIGTRAP when its first confirmed
conversation initialized CEF inside GPUI's running AppKit loop. Embedded CEF now
uses the external message pump, matching the retained GPUI pump and avoiding
native run-loop observers installed halfway through an iteration.

CEF's visible native first responder now receives editing key equivalents before
the GPUI host view. Command arrows and deletion follow the same route as the
clipboard shortcuts, including AppKit's Function flag on navigation events.
Global mew commands retain their original window handler. Browser roots are weak
references and only a focused visible descendant can receive the handoff.

The real AppKit regression reproduced host interception before the fix and now
passes focus, visibility, declined-command, repeated-registration and global
shortcut cases. All 17 host/browser tests and strict Clippy passed. Packaged CEF
painted a local fixture, accepted native input/clicks and scrolling, resized with
the host window, retained distinct page state across conversations and exited
cleanly. Clipboard commands additionally require the native Edit menu; that
application-menu correction is verified separately from the responder bridge.

## 2026-10-17 - Native IME geometry and Edit menu

AppKit can query candidate geometry between a composition callback and GPUI's
next paint. Shell text changes now reshape the focused field synchronously using
its painted font, size and wrapping width. Paint invalidates native character
coordinates when focused geometry, style or selection changes. The physical
Pinyin check confirmed the popup beside the composer text after this correction.
Temporary native-coordinate logging was removed and the GPUI dependency cache
was restored exactly before rebuilding.

The app now exposes native Cut, Copy, Paste and Select All menu items. Bindings
are registered before menu creation, and typed editing actions live on each
rendered shell field. Chromium can use AppKit's first responder while GPUI fields
retain Unicode selection and composer image attachments. Duplicate raw paste
and select-all paths were removed. Native page paste now works in UI automation;
the physical clipboard roundtrip and clean-build multiline/resize Pinyin checks
remain pending in the isolated QA window.

All 194 desktop, 9 browser-host and 8 CEF tests passed, along with the real AppKit
responder regression. New behavior coverage exercises composition bounds before
repaint across all five fields, Unicode clipboard roundtrips, hidden-field menu
availability and actual image attachment bytes. Strict Clippy for all affected
targets, formatting, architecture and theme checks passed. The final native
binary built and the complete debug app bundle was refreshed. The maintained
focus/input and verification guides document these native integration rules.

## 2026-10-17 - Visible field selection and window-move IME refresh

The apparent Copy deletion reproduced as a paint defect: selected GPUI text kept
its value but vanished because its inverted foreground lacked the selection
background. Shell fields now paint the paired theme background before glyphs,
at its intended opacity, and skip that pass when there is no selection. Native
UI checks retained the selected composer text and pasted a second identical copy.
The CEF input also completed an actual copy/paste roundtrip with its URL draft
unchanged. App quit exited cleanly, reaped CEF helpers and left the attach-only
QA daemon alive.

The user confirmed first-line and multiline/resize Pinyin placement, then found
that the popup did not follow window movement. The existing window-bounds
observer now invalidates native character coordinates even when the field's
local rectangle is unchanged. Physical candidate tracking during and after a
window drag remains pending in the corrected isolated QA app.

The five-field clipboard regression now checks the actual painted selection
background as well as retained text, glyph geometry and clipboard contents.
Removing the background-paint call reproduces its failure. All 211 affected Rust
tests and the real AppKit responder regression passed; the focused paint test
also passed after avoiding background work for empty selections. Strict desktop
Clippy, formatting and the native build passed, and the debug bundle was
refreshed. The input and native-smoke guides cover separate background painting
and window movement.

## 2026-10-17 - Native manual QA closeout

The user clarified that the remaining IME report concerned live window resizing.
Candidates dismiss during window drag and remain at their screen position during
live resize, matching the user's comparison with other apps. Initial placement,
second/wrapped-line composition and post-resize placement were confirmed in the
native QA checks. The extra window-bounds invalidation added for the movement
report was removed because no distinct mew defect remained. Composition callbacks
still refresh shaped geometry before native queries, and painted field changes
still invalidate native character coordinates.

Cmd-C was the reported Copy shortcut. Its apparent deletion was reproduced as
invisible selected GPUI text; the retained value and clipboard stayed intact.
The selection-background fix remains, with real composer and CEF copy/paste
roundtrips verified. Packaged CEF rendering, native input, resize, scrolling,
retained pages and clean shutdown checks are complete for this macOS setup.

All 194 desktop tests passed after removing the unnecessary invalidation; the
unchanged 17 host/browser tests and real AppKit responder regression had already
passed. Formatting, native build and final debug packaging passed. The QA app
exited cleanly and its helpers were reaped. The isolated daemon and fixture
server were then stopped, both disposable QA directories were removed, and small
diagnostic logs/fixture sources were retained under the process temporary root.
The selected keyboard layout is U.S. The native-smoke guide now records the
observed platform behavior rather than requiring the popup to follow a drag.

Optional follow-up: expose native Edit menu actions for terminal/transcript
focus; their existing keyboard clipboard shortcuts remain supported.

# 2026-10-22 — iOS tools browsing and remote workspace review

Added a searchable tools sheet to the chat menu, reusing the transcript's
input/output/error rows. Individual tool disclosures are accessible buttons with
state and expansion hints. The chat toolbar now opens workspace review: changed
file summaries, rename origins, binary/empty/error states, and horizontally
scrollable line-numbered hunks. Review starts at the first line and left edge.

Mobile core exposes the existing daemon diff API through typed UniFFI records
and origin-preserving events. Requests require the confirmed attachment and
expire when its generation changes. Swift accepts only the current daemon,
session and request; disconnects stop loading and late replies cannot replace a
newer review. Regenerated matching Swift/header bindings and device, simulator
and host release libraries. Updated iOS docs, including the current single-use
pairing flow and the existing older-history limitation.

Verified 44 mobile unit tests, all 4 real iroh integration tests, and all 38 iOS
application tests on iPhone 17 / iOS 26.4. Real-daemon review coverage reads fresh
remote files after same-line-count edits and preserves non-repository failures.
Inspected light/dark simulator renders; removed the temporary rendering fixture
after correcting the initial scroll alignment. Scoped all-target mobile Clippy,
workspace strict Clippy, formatting and architecture checks pass. The workspace
still emits its existing future-compatibility notice for the block dependency.
Native computer-use automation was unavailable, so a paired interactive phone
walkthrough is not claimed.

Follow-ups: expose older history pages and richer worker/job details. The existing
project.yml also differs from the checked-in Xcode project's package pin and test
target; this pass verified the checked-in project without regenerating it.

# 2026-10-22 — iOS older conversation history

Exposed the shared history cursor through mobile snapshots and added confirmed,
single-flight older-page requests. Older pages emit a distinct mobile event so
loading history does not replay attachment actions or persona preferences.
Duplicate/non-advancing pages and replies after attachment changes are ignored.
The chat offers older-message loading with progress, retry errors, and an anchor
to retain the current reading position instead of following the streaming tail.

Verified 47 mobile unit tests, 40 iOS application tests, regenerated matching
device/simulator/host libraries and Swift bindings, and a real iroh integration
test loading 61 messages over three pages in exact chronological order. The
broader verification pass follows worker/job detail implementation.

# 2026-10-22 — iOS worker and background job details

Added live worker/job activity snapshots and a chat activity sheet. Worker
transcripts load through the parent session without changing the selected
conversation. Background output uses bounded UTF-8 chunks, validates byte
offsets, rejects stale/duplicate replies, and preserves output on disconnect.
Details show loading, empty, failure and incomplete-capture states.

Verified 50 mobile unit tests and 43 iOS application tests, rebuilt matching
device/simulator/host libraries and bindings, and exercised actual persisted
child history and shell output through a real iroh daemon. The integration
checks exact output across the 64 KiB boundary, a multi-byte character,
missing jobs and unauthorized child reads. The daemon suite also passes
(136 tests, one existing ignored test). Independent review found tool-state
projection and streaming/history display defects to fix in the next chunk.

# 2026-10-22 — iOS streaming and tool-state regression fixes

Replaced Rust debug payloads with stable pending/running/completed/error tool
states across history, live events and part updates. Tool rows and accessibility
now receive the intended short state while input/output/error stay separate.
Chat snapshots exclude the current streaming part from the completed transcript;
part completion transfers it back without duplicating text or dropping earlier
completed parts. Added regressions for both bugs and malformed/empty job chunks.

Verified the regressions fail before their fixes, then pass. The final related
Rust suites pass 289 tests, including 51 mobile unit tests and all seven real
iroh tests. All 45 iOS application tests pass after removing temporary rendering
fixtures. Inspected ten light/dark simulator captures covering chat history,
tool states, activity, worker history and job output. Rebuilt matching device,
simulator and host libraries/bindings; strict all-target mobile Clippy,
formatting, architecture and generated-theme checks pass. Independent reviewers
confirmed both required findings are resolved.

# 2026-10-22 — bounded worker history and final iOS verification

Bound child transcript reads to the shared 8 MiB history budget before
decoding. Oversized transcripts return a request-scoped error instead of
creating an unbounded mobile response. The real-daemon regression fails
before the fix and passes after it, including exactly-at-limit reads and
a valid read on the same connection after an oversized error.

Final verification passes 425 related Rust tests across client/mobile,
protocol, diff, session and daemon suites, plus all 45 iOS application
tests. This includes seven real iroh tests and another mobile worker/job
smoke test after the daemon bound. Strict all-target daemon and mobile
Clippy pass, along with the earlier workspace/architecture/theme checks.
One existing daemon browser test stays ignored because it requires Chrome
and agent-browser; no mobile tests are skipped. Independent review found
no issues with the bounded reader.

Documented the worker-history size limit, corrected routine build commands
to use the checked-in Xcode project, and added repeatable verification
commands and a physical-phone checklist to dev-mobile.md. Interactive
pairing, background/network transitions, VoiceOver and long-history phone
performance still need a device walkthrough. Temporary screenshot fixtures
and access-level changes are removed; captures remain outside the repo.

# 2026-10-22 — iOS cleanliness and UX pass

Review and worker refreshes retain the last successful content, scoped to the
same daemon/parent/worker, with shared progress and retry feedback. Successful
empty results still replace prior content. Worker initial failures now offer
an inline retry. Job output distinguishes loading, no captured output and end
of output; reload and incremental-read controls have specific labels.

Tool disclosures have 44-point targets and use shared state colors. Corrected
millisecond duration formatting, including clock-boundary cases, and update
running timers once per second. Reused JSON formatting and eliminated temporary
flatten/search arrays. Added behavior coverage for refresh retention, immediate
send failures, empty replacement, origin isolation and time formatting.

Three regressions failed before their fixes. All 49 iOS behavior tests pass
after removing capture fixtures. Inspected light/dark tool states, refresh/error
feedback, an empty completed job and a larger-text worker retry state. Captured
a six-second GIF of real simulator renders driven by seeded refresh/failure/
retry responses. Independent breaker/simplifier/operator review found no
required changes; the captured-output wording nit was corrected. Project-file
validation and diff whitespace checks pass.

Verification follow-up: mew-agent/src/tools.rs creates some terminal ToolTime
records with start and end both set at completion (e.g. the generic execution
path at lines 657/672). A tool can show elapsed time while running then <1s on
completion. The iOS formatter now interprets milliseconds correctly; preserving
the original start in agent-produced metadata needs a separate runtime fix.

# 2026-10-22 — compact iOS tools in conversation

Removed text-message vertical padding from tool-only assistant entries and
extra list-cell padding from the tools sheet. Disclosure buttons retain their
44-point minimum. A rendered layout regression reproduces the former 70-point
tool-only message and now verifies a compact 44–50-point height.

All 50 iOS tests pass after removing the temporary capture fixture and expansion
trigger. Inspected seeded conversations in light/dark mode with surrounding user
and assistant text, collapsed tools and an expanded shell result. Saved context
screenshots and a six-second disclosure preview outside the repository.

# 2026-10-22 — consolidated iOS tool activity

Consecutive tools at the same transcript level now share a compact disclosure,
including calls spread across assistant messages. Summaries describe the work,
such as "Edited 1 file and ran 2 commands" or "Ran 3 commands". Expanded rows
show actual commands and file names, with input/output available per call.
Assistant text, reasoning, errors and user/system turns separate groups;
invisible user turns retain their boundary effect. Worker transcripts group
independently. Pending and failed calls retain honest status labels.

Group and per-call disclosure state follows tool identities when older pages
merge into an existing run. Display metadata is cached to avoid repeatedly
decoding large file-write inputs during live updates. The compact-row and
invisible-turn regressions failed before their fixes. All 63 iOS tests pass
after removing the temporary capture fixture and expansion trigger. Inspected
light/dark collapsed and expanded conversations and saved a disclosure GIF
outside the repository. Independent breaker, simplifier and operator review
found no remaining required changes; project validation and whitespace checks
pass. Physical-phone interaction checks remain on the verification checklist.

# 2026-10-22 — consistent iOS chat body size

Assistant paragraphs, lists, block quotes and links now use UIFont.systemFontSize,
matching user messages in both streaming and committed replies. Verified seeded
light/dark conversation renders with identical user and assistant text, plus list,
link and quote samples. Removed the capture fixture; all 63 iOS tests pass.

# 2026-10-22 — iOS app UX audit and navigation proposal

Reviewed pairing, app settings, daemon selection/recovery, session discovery and
chat controls, with the recent tool/review/activity work as context. Inspected
11 seeded simulator captures, including light/dark settings, offline and lost
pairing, new-chat entry, all-archived sessions and a pending chat switch. Two
independent source assessments checked design ownership and actual behavior.
Native computer control was unavailable; these are rendered fixture states,
not an interactive phone walkthrough. The critique companion skill and its
HTML detector were unavailable/inapplicable to this native SwiftUI app.

Confirmed follow-up issues:

- P1: AddDaemonView drops DialInfo.pairingToken before AppStore calls the
  tokenless addDaemon API. New invite-based authorization cannot succeed
  through this path; the core already provides addDaemonWithToken.
- P1: selectSession retains previous messages/streaming state while attachment
  is pending. The simulator showed a new Homelab chat title above the prior
  MacBook Pro chat content. The recorded selected session and attach request
  both targeted the new chat. Cross-daemon alert navigation also leaves a
  prior chat on the back stack without restoring its daemon on return.
- P2: Cold launch reconnects all saved daemons but restores no explicit daemon
  selection or working context. Connection timestamps cannot identify the
  user's last choice because all known daemons reconnect.
- P2: Per-daemon Settings actions open global app settings. That form mixes
  appearance, phone identity, paired-machine management and About.
- P2: Daemon Rename has a no-op Save handler. Connected session pull-to-refresh
  is also empty. Backoff's "retry now" calls connect, which ignores an existing
  connection instead of restarting its backoff attempt.
- P2: Auto-title displays a false default although the daemon defaults true;
  reconnect only replays true values. Auto-summary is stored per session in
  the UI but updates a shared daemon-wide atomic. Both need accurate scope
  and authoritative values before relocating their controls.
- P2: With only archived chats, the empty-state branch omits Show Archived.
  Reproduced in the simulator with three archived entries still in the store.
- P2: The model chip can initialize to the first catalog entry after the actual
  model event has arrived. The store also discards the model-list daemon ID.
- P3: Font settings promise app-wide changes but the root remains Mi Sans;
  Forget/Remove only removes the local connection and does not revoke daemon
  authorization. Copy should describe the actual effect.

Recommended direction for discussion: a daemon picker reachable from sessions
and chat, showing the selected daemon plus named connection states. Keep app
settings global, local daemon identity/pairing in named daemon details, real
daemon-wide configuration at daemon scope, and model/run controls with the chat.
Move raw node IDs and versions into details; use explicit Retry and Pair again
actions in recovery. Preserve drafts by daemon/session when switching.

Restore the last explicitly selected daemon and its last working location by
default, once identity transitions are reliable. Keep that daemon selected while
offline with visible reconnect/switch actions. Missing chat falls back to its
daemon's list; removed daemon falls back to the picker; no saved choice with one
paired daemon opens its list. Explicit alert/picker actions take precedence over
startup restoration. A new preference toggle is not needed initially.

Removed all temporary audit fixtures. The existing 63 iOS tests pass; they do
not cover the newly identified defects. Screenshots and attachment-state evidence
are saved outside the repo under ios-ux-audit. Implementation order proposed:
identity/pairing correctness, settings ownership and switcher, working-context
restoration, then remaining discovery/copy refinements and phone verification.

# 2026-10-22 — chronological iOS chat lists

Per-daemon rails now sort by recent activity instead of pending/running/idle
priority. Today, Yesterday, Previous 7 days, Previous 30 days and Older use
local calendar boundaries. Rows retain attention badges, show workspace names,
and allow two lines for titles. Pins remain markers rather than a sort override.

Canonical millisecond message/creation timestamps are preserved. Live alert
receipt times are held separately by daemon/session for the app lifetime, so a
new alert promotes its chat without permanently prioritizing unresolved badges.
Unknown-chat alerts request metadata from their originating daemon before the
chat enters the list. Connected pull-to-refresh now requests sessions, including
from empty states. Archive access remains visible when all chats are archived.

The unknown-chat discovery regression failed before its fix. All 72 iOS tests
pass after removing the capture fixture, including nine timeline tests for
timestamp units/fallbacks, stable identities/ties, day/DST boundaries, filtering,
alert promotion across list refreshes, late metadata, monotonic receipt times,
and refresh origin isolation. Inspected light/dark alert promotion and archived/
empty states; saved a seeded simulator GIF outside the repo. Independent review
found no remaining required changes. Calendar cutoffs are calculated once per
projection; a host benchmark of 2,400 entries improved from ~12 ms to ~0.06 ms.

This chunk keeps existing per-daemon navigation. The optional question about a
combined All-daemons view remains open for the switcher/navigation pass.

# 2026-10-22 — compact iOS chat list

Reduced chat-row insets and date-section spacing without shrinking body text.
Titles use one line at standard text sizes and wrap fully at accessibility
sizes. Workspace, activity, attention badges and pin markers remain visible;
rows retain a 44-point minimum touch target. Date headings use a smaller
semantic text style while retaining their native header contrast.

Inspected seeded simulator captures at 393- and 320-point widths, in light
and dark mode, and at accessibility text size. The populated reference now
fits twelve chats instead of seven at the standard size. Before/after images
are saved outside the repo under ios-compact-list. Removed the temporary
capture fixture; all 72 iOS tests pass on the final sources.

# 2026-10-22 — chat-list spacing adjustment

Added two points of inset above and below each chat row in response to the
compact-list preview feedback. The total four-point increase gives rows a
little more separation. All 72 iOS tests pass after the adjustment.

# 2026-10-22 — mobile daemon settings and connection APIs

Added authoritative automation settings reads and setter replies. Auto-title
retains its connection scope; auto-summary retains daemon-wide scope, with
change notifications to attached clients. Mobile snapshots retain confirmed
settings and clear them on disconnect. Added persistent local daemon nickname
updates with save-failure rollback and a retry action that interrupts backoff
without discarding the requested chat or cached state.

Verified 120 protocol tests, 84 daemon tests (one existing browser-dependent
ignore), and 59 mobile-core tests. Rebuilt device, simulator and host core
artifacts and regenerated the Swift bindings with just ios-core. Swift screen
and navigation integration follows in the next chunk.

# 2026-10-22 — daemon settings and session recovery safeguards

Settings notifications now reach authenticated websocket clients even before
they attach a chat. Queued automation mutations expire with their connection;
new-chat commands also expire on reconnect or superseding attachment. Mobile
tracks actually sent create/attach replies, rejects stale ready/history events,
and emits distinct creation and attachment failure events. Daemon failures
carry operation/session identity alongside the legacy error reply. Older
daemons retain generic errors but require an update for typed recovery.

Verified 68 mobile-core, 126 protocol, 86 daemon-library and seven daemon
integration tests, with one existing browser-dependent ignore. The real iroh
listener/streaming round trip includes creation confirmation. Strict all-target
Clippy and formatting pass. Rebuilt all iOS core slices from frozen sources and
regenerated bindings. Disk exhaustion interrupted the final gate; removing only
the rebuildable host incremental cache allowed the checks to finish.

# 2026-10-22 — iOS settings ownership and working-location restoration

Separated app preferences from saved-machine details. Daemon screens expose
persisted local nicknames, retry and re-pair actions, confirmed automation
settings with explicit connection/daemon scope, and accurate removal wording.
Chat and list headers open a machine switcher with connection and attention
state. Navigation restores the last explicitly selected machine and chat/list,
retains offline selections, and falls back when saved targets disappear.

Drafts and model selection remain scoped to their daemon/chat. Pairing preserves
invite credentials, re-pair replaces the live connection, and attachment failures
offer scoped retry while disabling sending. Delayed creation, history, slash
replies and removed-machine alerts cannot select or populate another chat.

All 101 iOS tests pass on both simulator and the paired iPhone 17 Pro with the
final sources. Fixed physical test-target signing using the existing team and
device signing identity; the normal phone app launch also succeeded. The Rust
gates and real iroh creation/streaming smoke passed in the preceding chunk.
Inspected seeded simulator screenshots in light/dark and accessibility sizes,
plus a switching GIF showing independent drafts; captures live outside the repo.
Removed all temporary capture fixtures and updated mobile/user documentation.

New settings and typed attachment recovery require an updated daemon. Physical
behavior tests passed, but a complete hands-on live-phone gesture/reconnect
walkthrough remains outstanding.

# 2026-10-22 — local iOS presentation and feedback settings

Added persisted phone-only appearance, haptic feedback, foreground alert
categories and machine mutes, plus review line wrapping, line numbers and
independent text size. Review preferences have a live diff preview and follow
Dynamic Type. Font and connection identity details are one tap from the main
settings page. Diagnostic sharing exports only versions and connection states;
names, identities, credentials, raw errors, paths and conversation content are
excluded. Corrected banner icons to match the mobile core's actual alert kinds.

Muted alerts retain request queues, conversation activity and submission/error
state. Background events do not present or replay feedback. Accepted sends and
retries share feedback behavior; rejected sends remain silent. Direct action
failures remain visible while the app is active. The QR scanner also respects
the haptic preference.

All 116 tests pass on simulator and physical iPhone, including preference
restoration/isolation, invalid-value fallbacks, alert scopes and lifecycle,
request retention, failed-delivery recovery, retry feedback and accessible
wrapped review layout. Inspected seeded light/dark simulator settings and
scrolling/wrapped diff captures; saved a comparison GIF outside the repo and
removed the temporary fixture. Physical haptic feel and a complete hands-on
gesture walkthrough remain manual verification work.

# 2026-10-22 — daemon new-chat defaults and device management

Added full-control-only daemon settings reads, saving the exact attached chat's
confirmed policy as new-chat defaults, reset to startup defaults, and paired
device inspection/revocation. Defaults persist under the session directory and
apply only to new chats. Failed writes preserve prior values; corrupt defaults
fail visibly and can be reset. Legacy trusted nodes and scoped device records
share management operations, while token-only connections report unavailable
device management explicitly.

Revocation persists before confirmation, closes existing connections and denies
later commands. Authorization is rechecked through asynchronous waits and inside
persisted mutations. Independent monitoring interrupts blocked operations; a
receipt lock preserves self-revocation confirmation ordering. Shutdown bounds
writer backpressure and waits for the peer's WebSocket close acknowledgment
before dropping the QUIC transport. Protocol, Rust client, TypeScript client and
mobile APIs retain request identities. Old-daemon decoder errors and queued
management failures cannot fail an unrelated chat.

Verified 107 daemon tests with one existing browser-dependent ignore, 74
mobile-core tests, protocol roundtrips, 31 TypeScript client tests and typecheck,
strict scoped all-target Clippy, formatting and architecture checks. The real
iroh M0 round trip covers defaults read/save/reset and self-revocation receipt
through clean connection closure. Rebuilt device/simulator/host core artifacts
and regenerated the checked-in Swift bindings. All 125 iOS tests pass on both
simulator and physical iPhone using the rebuilt core; the Swift integration is
recorded in the next chunk.

# 2026-10-22 — iOS new-chat defaults and paired-device screens

Machine details now links to new-chat defaults and paired-device management.
Defaults show confirmed policy, preview the open chat's settings before saving,
and explain that changes affect new chats from every client. Save, reset and
revocation require explicit confirmation. Device details show access scope,
pairing date and copyable identity; self-revocation explains disconnection and
re-pairing. Confirmed revocation retains its detail screen with an access-revoked
state even after its list row disappears.

Reads and mutations correlate daemon/request identities, prohibit overlapping
requests, expire after five seconds, and invalidate on disconnect/removal.
Unsolicited updates do not acknowledge another pending mutation, and failed
operations retain prior confirmed values. Saving requires the exact confirmed
selected chat. Updated-daemon and full-control requirements are visible.

All 125 tests pass on simulator and physical iPhone from the final sources,
including timeout/chat isolation and navigation through confirmed revocation.
Inspected seeded simulator previews of defaults, paired devices, revocation,
loading, offline and permission failures, plus dark mode and accessibility text.
Saved a before/after revocation GIF outside the repo, removed capture fixtures
and updated user/developer documentation. Full-workspace pre-commit Clippy,
formatting and architecture checks pass. Physical haptic feel, VoiceOver,
keyboard/gesture behavior and live network-change walkthroughs remain manual
verification work.

# 2026-10-22 — combined iOS chats with machine filters

Chats is now the home screen, merging saved machines into one chronological
timeline with All and per-machine filters. Rows retain machine-scoped identity,
name their machine, and explicitly mark offline cached entries. The selected
filter persists independently of the open chat and drafts; removed filters fall
back to All. Machine management remains available from the toolbar, and the chat
switcher retains each machine's remembered conversation.

Pin/archive/rename/delete, project reads and new-chat creation carry explicit
machine identities. All asks for a machine before the project picker; a machine
filter uses its own connection. Offline mutations and creation are disabled.
Returning to the list refreshes summaries through the navigation transition,
including newly created empty chats. Pending creation cannot navigate after a
filter or destination change. Accessibility text sizes stack row metadata, and
the filter strip keeps the selected machine visible.

All 135 tests pass on both simulator and the unlocked physical iPhone, including
merged ordering/archives, duplicate chat IDs, offline cache, scoped mutations,
filter/chat restoration, creation routing and create/Back/refresh behavior.
Inspected seeded light/dark, filtered/offline, accessibility-size and chat-context
captures, plus a GIF comparing filter and navigation states. Removed temporary
capture fixtures and updated mobile documentation. Three review lenses found
no remaining blockers after fixing list refresh and explicit offline labeling.
Hands-on VoiceOver, gestures, keyboard and live network changes remain part of
the wider verification pass.

# 2026-10-24 — GPUI UX assessment against the Codex GUI reference

Recorded a provisional comparison in
`notes/gpui-codex-ux-review-2026-10-24.md`, using two independent native-source
assessments and the interactive Codex workspace example in current official
desktop documentation. The user prioritized crowded layout and starting or
switching projects/chats. Findings center on expanded auxiliary-pane defaults,
working-location selection, project identity in chat tabs, and composer density.

Identified a source-level resize defect: the width-changed boolean short-circuits
the workbench-collapse check. Also recorded silent follow-up submission while
running, positional multi-question answers, and uneven control semantics.
Recommendations retain existing panes, workspace grouping, drafts and view-state
ownership. No product code was changed and no behavior tests were run.

Verified 26 report source links and their line anchors, checked the cited source
paths, and ran the whitespace diff check. Native computer use failed with an
operating-system permission error, so installed-app side-by-side inspection,
visual scoring, motion, and native interaction verification remain outstanding.
The official documentation example is explicitly distinguished from the installed
Codex app throughout the report.

# 2026-10-24 — integrate the GPUI sidebar and consolidate chat navigation

Used the user's Codex screenshot as the layout reference and their explicit
decision to remove open-chat tabs. The workspace sidebar now owns chat
navigation, continues into its titlebar surface, and places New chat above the
project list. The titlebar shows workspace/chat context. Search and task filters
open on demand through the search control or Command-K. Idle workspace-root
chats use compact rows with full-row selection; path and age remain in tooltips
and accessible labels, and nested directories/attention states retain detail.

New chat inherits the selected workspace. Selecting a chat reveals its workspace;
reselecting an attached chat keeps its loaded content. Closing a chat returns
to the unbound composer while preserving its draft for reopening. Removed
conversation-tab state, synchronization, and numeric tab shortcuts while
retaining the existing draft, request, browser-page, and view-state ownership.
Fixed the resize short-circuit so narrowing the window checks workbench collapse.

Behavior regressions were reproduced before their fixes. All 199 desktop tests
pass, including GPUI entity/navigation and painted-layout checks. Strict desktop
all-target Clippy, native build, formatting, architecture, generated-theme, and
diff checks pass. Tests used isolated settings/session directories and the
installed CEF SDK. The compiler-cache wrapper failed with an OS permission error;
running rustc directly completed the same checks. Updated desktop design guidance
and the review follow-up after verification. Live native visual, pointer, and
motion checks remain blocked by the computer-use OS permission error.

# 2026-10-24 - rebuild the native desktop as three full-height panes

Rebuilt the GPUI shell around the user's confirmed Codex reference: navigation,
conversation and a larger work pane, each with its own aligned top header and
continuous divider. Navigation keeps sole ownership of chat switching. The
conversation starts at 480 px; work content receives the remaining width and
additional space when the window grows. Divider dragging retains conversation
width per chat. Legacy saved workbench widths adopt the new conversation default.

Replaced the work pane's vertical icon rail with horizontal Browser, Changes,
Files and Activity tabs. Changes uses the available document area for the diff,
with changed files beside it in wide panes and above it in narrower panes. The
terminal docks below work content in split view and below the conversation when
work is folded. Navigation width also clamps on resize to preserve the minimum
usable conversation width. Removed obsolete slide offsets and the work pane's
clipped collapsed rail. Draft, browser, request and terminal ownership remain
in their existing layers.

Reproduced layout and legacy-sizing gaps before implementation. All 203 desktop
and 131 config tests pass, including actual GPUI pane/header geometry, divider
dragging, window growth, tab clicks, reduced-motion toggles, terminal docking,
narrow-window minima and binary/text diff geometry. Strict desktop/config
all-target Clippy, native desktop build, formatting, architecture and generated
theme checks pass. Tests use isolated settings/session directories; the real
local transport tests require sandbox permission for listeners/subprocesses.
Updated design, animation and comparison notes after verification. Native
inspection was retried and still fails with the computer-use OS permission
error, so live appearance, motion, VoiceOver and packaged CEF smoke remain
unverified.

# 2026-10-24 - add a tabbed work workspace with independent browser pages

Used the user's new-tab screenshot to replace the fixed work-view category
strip with closable tabs, a persistent plus control and a new-tab launcher.
The launcher provides URL entry and existing Changes, Terminal, Files and
Activity tools. Tools reuse their open tab; each browser/new-tab view owns an
independent retained page, URL draft, title and error state. Transcript links
open separate browser tabs. File-tree actions retain their external-open behavior.

Terminal now fills its selected work tab and keeps the narrow-window fallback
below the conversation. The tab strip scrolls the selected tab into view while
keeping the plus control accessible. Command-T opens a work tab and Command-W
closes work content in its focus scope; conversation closing and drafts retain
their existing behavior. Tab order, selection and browser target persist per
chat. First visits inherit pane sizing with a fresh work workspace, and legacy
saved views migrate into tool tabs.

Extended native browser ownership with the tab identity. The daemon target
follows each chat's last selected browser tab, and closing a tab revokes only
its page. Registration and revocation replies drain before reactivation so late
registration failures cannot mark a reselected page unavailable. Background
metadata preserves address drafts and updates the matching tab. Folded work
content unmounts input fields and avoids mounting the terminal entity twice.
Removed the obsolete browser panel entry points and terminal dock animation.

All 217 desktop, 131 config and 10 browser-host tests pass. The opt-in real-daemon
browser test also passes with isolated headless Chrome and the bundled
agent-browser 0.39.2. Strict all-target Clippy for the affected crates, native
desktop build, formatting, architecture and generated-theme checks pass.
Updated the design, ownership, skill and comparison guidance after verification.
Native inspection was retried and still fails with the computer-use OS
permission error; live appearance, CEF embedding, VoiceOver and motion remain
unverified.

# 2026-10-24 - verify native panes and fix browser lifecycle failures

Native inspection works after reverting the recent Codex/OpenCode configuration
changes. Used a disposable app/helper bundle identity with isolated settings,
sessions, CEF cache, local HTML fixtures and a real fake-provider daemon. Direct
Codex inspection is denied by the tool's safety policy; the supplied screenshots
remain the visual comparison reference.

Reproduced transcript rows touching the pane dividers and moved horizontal
padding onto the list parent. Reproduced CEF target replies losing their owning
JSON Value and kept it alive through nested dictionary reads. Reproduced blank
tab replacement quitting the app: CEF's default handler closes the containing
window. Embedded close handling now queues child-view removal, completing page
destruction while preserving the GPUI window and sibling pages.

Native testing also exposed extra Chromium windows from initially pinning a
fresh agent-browser session. Registration now selects and persists the exact
existing target before pinning it, checks JSON target identity and persistence
warnings, and closes CLI sessions without reconnecting during cleanup. Extended
the real-CLI regression to reject added page targets through registration,
browser operations and owned-page closure. Each reproduced gap failed its
regression before the fix.

Verified native sidebar collapse/restore, new-chat navigation and draft return,
Files and full-pane Terminal launch, independent retained browser inputs across
tabs and chat navigation, restored browser navigation after restart on a tool
tab, and blank-page retirement without app exit or extra Chromium windows.
Native divider dragging could not be established through the inspection tool;
the existing GPUI pointer/geometry tests cover it. VoiceOver, physical IME and
motion quality remain unverified.

All 218 desktop, 9 CEF host, 112 tools unit and 8 tools integration tests pass.
The opt-in native CEF target-parser regression, real-CLI page-isolation test and
all 5 daemon browser tests, including real Chrome integration, pass as well.
Strict all-target Clippy for the affected crates, native build and packaging,
formatting, architecture and generated-theme checks pass. Updated the native
host and comparison notes after the smoke test.

# 2026-10-24 - polish the active desktop conversation

Focused on active chat, as requested. Transcript and composer now share a
centered 680 px content column and 24 px pane gutters. Long user messages wrap
within the pane instead of clipping at its left edge. Body text uses 15 px type
and 24 px leading, with separate heading/code leading. Messages have clearer
turn spacing; parts remain closer together, and virtual paragraph chunks do
not gain an artificial gap. Consistent first-turn padding preserves the visible
text position when older history is prepended.

Collapsed completed tools use quieter rows, retaining disclosure and status.
Native expansion exposed existing zero-height tool input/output previews;
their virtual lists, including diffs, now infer content height within bounded
previews. Heading parsing also retained the source newline, creating an empty
line after headings; the parser now trims it. Composer settings wrap when long
labels need room, send keeps its size, and the workspace path truncates with
its full accessible label retained. Removed the obsolete window-width helper
and replaced its pure cap test with actual pane/message/composer geometry tests.

Reproduced clipping, turn/part spacing, narrow settings/path overflow, blank
tool output, heading newlines, virtual paragraph gaps and history anchor shifts
before their fixes. All 224 desktop tests pass, including the new actual GPUI
geometry, disclosure and history-prepend regressions. Strict all-target desktop
Clippy, native build and packaging, formatting, architecture and generated-theme
checks pass. The packaged
isolated app confirms wide and split conversation layout, visible expanded tool
input/output, corrected heading gaps, text selection/replacement and multiline
Unicode paste. Physical IME, VoiceOver and native light-theme appearance remain
unverified. Updated design guidance after verification.

# 2026-10-24 - group completed desktop tool activity

Used the supplied Codex screenshot to replace consecutive completed tool rows
with compact activity summaries and call counts. Groups span assistant provider
messages, while prose, reasoning, user turns and unfinished/failed calls remain
boundaries. Expanding a group reveals the original virtualized calls and their
input, output and diffs. Category icons distinguish files, commands and browser
activity. Long summaries truncate while retaining the full accessible label.

Completion invalidates the projection even when markdown is unchanged. Open
call details survive grouping, merged history groups remain usable, and domain
anchors preserve reading position during automatic regrouping. Anchors that
fall back to a short summary discard offsets into the original taller call.

All 232 desktop tests pass, including failing-first disclosure, boundary,
completion, history merge, narrow summary and real GPUI scroll regressions.
Strict desktop Clippy, native build, formatting, architecture and generated-theme
checks pass. Native QA confirms dark/light summary contrast, truncation in the
split pane, expanded command input/output, visible running/failed calls and
Space activation. The light-theme pass also exposed an existing dark syntax
palette in code fences; that separate fix follows this commit. Physical IME and
VoiceOver remain unverified.

# 2026-10-24 - keep desktop code fences readable across themes

Native light-mode QA exposed code fences retaining the generated dark syntax
palette. The desktop now builds its highlighter from the selected theme's
foreground and syntax tokens, sharing the existing scope mapping with theme
codegen. Theme reload recolors cached code without reparsing or replacing the
message source. Streaming cache updates lazily reuse one themed highlighter
when code blocks need it. Generated theme outputs remain unchanged.

Reproduced the stale light-mode string color in a failing GPUI regression before
the fix. All 233 desktop tests and 43 markdown-stream unit/integration tests
pass. Strict all-target Clippy for desktop, markdown-stream and TUI, an explicit
native build, packaging, formatting, architecture and generated-theme checks
pass. The rebuilt isolated app confirms readable light-mode code and live
recoloring of the same conversation when returning to dark mode. A fresh review
found no further palette/cache correctness issues. Physical IME and VoiceOver
remain unverified.

# 2026-10-24 - review the remaining active-chat UX gaps

Compared the current native chat in split and wide layouts with the supplied
Codex screenshots, supported by two independent visual/source assessments.
Direct Codex inspection remains safety-denied. Reproduced an eight-line unsent
draft painting through composer controls/footer, and inspected the two-stage
group/call disclosure and raw input/output hierarchy. Cleared the QA draft and
restored its pane layout afterward. No product source changed for this review.

Appended the evidence, severity, source anchors and proposed order to the
existing GPUI comparison notes. Editor scrolling, content selection/copy and
markdown fidelity take priority; quieter singleton/progress rows and composer
controls follow. The edited-files result handoff is recorded as a product
opportunity. Clipboard focus routing and source-file link handling remain
source-supported candidates requiring behavior tests. No HTML detector scan,
new automated test run, native streaming or VoiceOver check is claimed.

# 2026-10-24 - select and copy desktop chat content

Code fences and tool input/output/diffs now share the transcript selection
surface. Dedicated copy controls copy the complete fence or section, including
virtual code chunks and output beyond the visible preview. Tool input copies
the formatted JSON shown in its details. Selection preserves Unicode and
source newline bytes across line and virtual-row boundaries.

Selecting transcript content moves Copy focus out of the composer, fixing the
reproduced case where Cmd-C copied a stale draft selection. Typed Copy actions
also serve the native Edit menu. Interaction layouts register after prepaint so
virtual-list measurement cannot expose an unpainted layout to pointer events.

Six focused GPUI content tests pass, including actual drag, scroll and clipboard
behavior. Native QA in the isolated packaged app confirms full code/result
buttons, partial code/output selection after editing a draft, correct Cmd-C
routing, and readable selection in dark and light modes. Physical IME and
VoiceOver remain unverified. Markdown structure and activity hierarchy remain
separate follow-up work.

# 2026-10-24 - scroll long desktop drafts within the editor

The composer now measures and shapes the complete draft inside its existing
height cap. Text, selection and caret share a clipped scrolling viewport with
pointer hit testing and native range geometry. Manual wheel scrolling holds
until editing or a relevant caret/geometry change. Composer geometry remains
available while another shell input owns native text focus.

Up/Down and Shift-Up/Down navigate visual draft rows before prompt history,
retain the horizontal position through short lines and respect soft-wrap
affinity. Native composition and selection refresh candidate geometry before
the next paint, including unchanged marked text with a moved selection.

All 247 desktop tests pass, including 24 composer tests with failing-first
coverage for scrolling, clipping, Unicode, width changes, pointer mapping,
keyboard navigation and synchronous native geometry. Strict desktop Clippy,
native build/packaging, formatting, architecture and generated-theme checks
pass. The isolated native app confirms bounded eight-line drafts, wheel
scrolling and Shift-arrow selection without toolbar overlap. Later wrapped-draft
and pane-width visual checks were limited by stale computer-use captures;
automated geometry coverage passed. Test drafts were cleared and owned QA
processes stopped. Physical IME and VoiceOver remain unverified.

# 2026-10-24 - keep virtual desktop code fences continuous

Long code fences retain virtual rows while splitting only at physical newlines.
Oversized individual lines remain intact for horizontal scrolling. Each fence
has one header/copy control, top and bottom edges only at its ends, and ordinary
20 px leading across internal row boundaries. Copy still uses the complete
original source, including chunk delimiters.

A retained horizontal scroll handle and common measured content width keep all
chunks aligned. Appended source retains its scroll position; replacements reset
it. Font or theme changes invalidate measured widths. Scroll state belongs to
the current markdown cache and is discarded with obsolete content.

Three source-splitting tests, two GPUI continuity/cache tests and six existing
copy regressions pass. The combined desktop suite passes all 261 tests, plus
strict Clippy, native build/packaging, formatting, architecture, generated-theme
checks and hooks. Native QA confirms one continuous 32-line fence and complete
copy in the isolated app, with readable syntax in dark and light themes.

# 2026-10-24 - preserve desktop markdown lists and tables

Lists retain ordered starts, sequential sibling numbers and nested marker depth
instead of becoming a flat set of bullets. Wrapped items use hanging content
columns; parent continuations keep their owning item. Existing inline styles
and links survive parsing and virtualization.

Tables now contain real cells and column alignment rather than pipe-delimited
text rows. Cells wrap within equal columns, headers have a quiet surface, and
wide tables scroll inside the conversation. Virtual chunks retain column
metadata and share horizontal position; only the first logical row is a header.
Escaped pipes, matched code spans, Unicode, empty cells and ragged rows are
covered. Center/right content is positioned directly because pinned GPUI text
hit testing omits text-alignment offsets.

Selection uses stable block identities and byte offsets for list items and
table cells. Copy reconstructs offscreen structured chunks in reading order,
with tabs between table cells and newlines between rows. Pointer targeting also
distinguishes cells on the same visual row.

The combined desktop suite passes all 261 tests; the final four focused layout
tests also pass after adding center-alignment coverage. Strict Clippy, native
build/packaging, formatting, architecture and generated-theme checks pass.
Native QA confirms nested/ordered markers, wrapping aligned tables, Unicode row
selection/copy and split-to-wide layout in dark and light modes. Test drafts
were cleared, theme/layout restored, and owned QA processes stopped. VoiceOver
and physical IME remain unverified. Nested block-level content and interactive
task checkboxes were not added in this pass.

# 2026-10-24 - quiet completed desktop tools and retain working feedback

Completed single tools now use one muted 20 px action row with the command or
path on the same line and no completed badge. Visual summaries flatten explicit
newlines while accessible labels retain the full command. Disclosure and complete
input/output/diff copying remain available. Active calls retain their explicit
state, and collapsed failures expose their first nonempty error line.

Working is now a compact status line above the composer with a synchronized,
12 FPS opacity pulse. It stays mounted through partial assistant replies, tool
updates and running metadata arriving before history. Reduced motion keeps a
visible static dot. Stop remains in the composer; required actions replace the
working row, and failed/waiting turns retain retry cards.

All 266 desktop tests pass. New failing-first tests cover one-line long/Unicode
and multiline summaries, pointer/keyboard disclosure, complete output copy,
active/error/completed transitions, stable working geometry through streaming,
empty history, cancellation, required actions and retry after a partial reply.
Strict all-target desktop Clippy, native build/packaging, formatting, architecture
and generated-theme checks pass.

Isolated native QA confirms dark/light and split/wide presentation, failure
excerpts, expanded output copy, working through partial text and removal on
completion. The real daemon's fake-provider turn was briefly paused after an
actual text delta for inspection, then resumed. Test drafts were cleared,
appearance/layout restored and owned QA processes stopped. Production provider
latency, VoiceOver and physical IME remain unverified.

# 2026-10-24 - sidebar inbox and consistent chat rows

Inbox is a permanent sidebar entry for nonarchived requests and unread finished
results, with a live count and an empty state. Its flat list puts requests first,
then recency and stable session identity, independent of pins, workspace collapse
and recent-chat limits. Search covers complete titles, working directories and
workspace names/paths. Shared-client read acknowledgement removes opened results;
requests remain until answered. Existing Running and Attention filters remain.

Chat rows stay 30 px tall across working folders and activity states. Titles
retain their complete normalized text and truncate to measured space. Age and
pin/archive actions share a fixed trailing slot, preserving the title's width on
hover. Read failures no longer add a second line or a persistent colored marker.
The hover preview shows full title, workspace, working directory, age and status.
Right-click and Shift-F10 expose the remaining chat actions; Escape and outside
clicks dismiss the menu. Hover uses visibility changes because changing display
between GPUI prepaint and paint reproduced a framework panic.

The Archived entry now opens recoverable chats and exposes Unarchive. Starting a
chat leaves Inbox or Archived so the workspace list can reveal the new task.
Pin/archive controls preserve selection and disappear when writing resumes.

All 275 desktop tests pass, including failing-first row geometry, action routing,
hover/focus transitions, menu dismissal, inbox state/count/order/search, read
updates, empty states, new-chat navigation and archive recovery. Actual GPUI
timers verify preview appearance/removal and unchanged row geometry. Strict
all-target desktop Clippy, native build/packaging, formatting, architecture and
generated-theme checks pass. The final allocation-only cleanup also passes the
18 sidebar regressions.

Isolated native QA confirms dark/light and 264/344 px sidebar layouts, pin/unpin,
archive/restore and context-menu dismissal. Two actual daemon/fake-provider
background turns entered Inbox; opening them reduced its count from two to zero.
Native hover could not be reliably sustained with the inspection tool; the
preview is covered by the GPUI hover/timer test. Test drafts are empty, appearance
and width restored, and owned QA processes stopped. VoiceOver and physical IME
remain unverified.

# 2026-10-24 - stabilize the desktop composer at narrow widths

The composer settings now stay on one 28 px toolbar row. Labels and footer text
use 11 px type; draft text stays at 15 px with its existing scrolling viewport.
Tighter spacing and text-led persona/model controls leave more room for selected
values. Unset choices use concise Model/Persona placeholders. Complete selected
values remain in accessible labels, while long visual labels truncate inside
bounded controls. Model/persona values use the identifiers the daemon supplies;
the protocol does not currently carry separate friendly model names.

Send and Stop keep their 28 px targets. All picker buttons retain 26 px height
and their actual measured popup anchors. The model control keeps its natural
width beside Send instead of stretching into unused space at wider pane sizes.

A failing-first layout check reproduced Send moving 36 px beneath the other
controls at the 420 px conversation minimum. Regression tests now cover long
and short names, custom permission labels, Unicode, Send/Stop, picker activation
and exact trigger anchors at four widths. A second native finding reproduced
the oversized short-model button in a focused test before fixing its flex growth.

All 276 desktop tests, strict all-target Clippy, native build/packaging,
formatting, architecture and generated-theme checks pass. Isolated native QA
confirms the 420 px split pane and wide conversation, dark/light appearance,
all three dropdowns and a long scrolling Unicode draft. Test drafts were cleared,
the initial theme/layout restored, and owned QA processes stopped. Physical IME
and VoiceOver remain unverified.


# 2026-10-24 - show catalog model names in the desktop composer

The catalog now retains models.dev names and Umans/Codex display names. Optional
`display_name` metadata travels through the existing daemon model list and shared
client state. The TypeScript client type and generated distribution include it;
older wire payloads and unnamed catalog entries still work without the field.

The desktop composer resolves the selected provider/model pair to its catalog
name. The model picker uses the same label, keeps the fully qualified ID in its
secondary details and accessible label, and searches both names and identifiers.
Switching, recent choices and saved policy retain their original routing IDs.
Blank names fall back to the exact model ID, and catalog updates refresh labels.

Failing-first checks reproduced dropped catalog/wire names, the long raw ID in
the composer, name searches returning no rows, and names lost by the daemon
lister. Verification passes: all 279 desktop tests, complete catalog/protocol/
shared-client/UI-model suites, the isolated daemon lister regression, 12 related
TUI tests and 31 TypeScript client tests. Strict all-target Clippy for affected
crates, native build/packaging, formatting, architecture and generated-theme
checks pass.

Isolated native QA used a real daemon with a local catalog fixture and loopback
provider endpoints. Dark/light and narrow/wide views show readable names;
searching by name, pointer selection and keyboard selection of an unnamed model
work. Saved policy confirms the original raw model identity. The QA app and its
daemon are stopped. No provider turn was submitted. Physical IME and VoiceOver
remain unverified.


# 2026-10-24 - compare the compact composer with the Codex reference

Completed a review-only comparison of commit `2bf41a2`. Two independent source
assessments and live native mew checks at 420, 480 and 600 px confirm ordinary
model/effort/persona values lose legibility only at the minimum width. A real
long-named attachment also exceeds the pane and hides its remove action. An
eight-line draft remains intact and follows the caret, but has no overflow cue.

Source inspection found primary-button/submission disagreements for empty
prompts and running AskUser answers. It also found that the model popup renders
400 px wide while placement uses 300 px, and placement omits Recent/header rows
from its height calculation. Native captures show the resulting menu occupying
the composer area. The review records exact evidence, priorities and scoped
heuristic scores in `notes/gpui-codex-ux-review-2026-10-24.md`.

Codex evidence remains the user-supplied screenshot; direct inspection is denied
by the computer-use safety policy. The HTML/JSX detector does not support native
Rust. No product code or tests were changed. No provider prompt was submitted;
the owned native QA app and daemon are stopped, draft cleared and width restored.


# 2026-10-24 - composer interaction fixes and narrow settings

Fixed attachment overflow and removal, model-picker geometry and primary-action
state before adapting the settings row. Long Unicode filenames truncate inside
wrapping chips while named 24 px remove buttons remain visible and tabbable.
Removal preserves the draft and restores editor focus.

The model picker shares its Recent/header inventory and exact size with its
placement calculation. Search and effort retain their height while model rows
scroll inside available window space. Model, persona and permission menus defer
redraw after trigger measurement, fixing stale anchors during resizing. Empty
and whitespace-only drafts and model switching disable Send. Pending questions
show an answer action and share Enter's existing response path; other running
turns retain Stop.

At conversation widths below 480 px, persona becomes a compact icon using the
existing picker. Effort remains a separate visible suffix while long model names
truncate. Compact mode follows measured editor width through pane transitions;
wider views retain persona text and naturally sized model controls.

Twelve new actual-GPUI regressions cover geometry, pointer/keyboard interaction,
Unicode attachments, question routing, disabled states, pane widths, transitions
and popup resizing. All 291 desktop tests, strict all-target desktop Clippy,
native build/packaging, formatting, architecture and generated-theme checks pass.
Isolated native QA at 420 px in dark mode and 480 px in light mode confirmed
legible model/effort, compact/expanded persona, attachment removal, popup fit
and accessible disabled Send. No provider prompt was submitted. The QA app and
owned daemon are stopped, draft cleared and fixture restored. Physical IME and
VoiceOver remain unverified. Long-draft overflow cues remain a separate item.


# 2026-10-24 - long-draft overflow cues and composer expansion

Long drafts now show their visual-line count and a persistent draggable scrollbar
in the existing right padding. A conditional Expand/Collapse control grows the
editor upward without changing the settings row or draft typography. The expanded
viewport uses at most half the conversation area and 360 px, with a measured
budget for attachments, errors, controls and terminal fallback. Short drafts
return to the original layout; short windows omit Expand when no growth fits.

Toggling preserves text, selection, marked ranges and an offscreen reading
position, and restores editor focus. A visible caret remains visible after
collapse. Track clicks and dragging scroll without starting text selection,
including release outside the editor. Accepted submission and actual draft-owner
changes reset expansion and dragging; failed sends and same-chat reselection
preserve expansion. The input hint now includes Shift+Enter and long-draft use.

Six new actual-GPUI tests cover four/five visual-row boundaries, soft wrapping,
Unicode, trailing newline, pointer/keyboard toggles, native range geometry,
manual reading positions, track/drag behavior, submission/navigation ownership,
short/tall windows, terminal fallback and eight wrapped attachments with an error.
All 297 desktop tests and strict all-target desktop Clippy pass. Native build and
packaging pass, as do formatting, architecture and generated-theme checks.

Isolated native QA confirmed the 420 px dark composer shows overflow, preserves
reading position on expansion and retains Collapse when all twelve lines fit.
Dragging a forty-line draft reaches its first line. A 480 px-tall light window
keeps the expanded editor and controls inside the pane with conversation space
above. Clearing the draft removes the information row and scrollbar. No provider
turn was submitted. The QA app and owned daemon are stopped and the fixture is
restored. Physical IME and VoiceOver remain unverified.


# 2026-10-24 - composer comparison after long-draft improvements

Reviewed commit `91c617d` against the supplied Codex screenshot, with fresh native
mew checks at 420, 480 and 600 px plus a short-window model menu. The default
layout now holds up; remaining visual issues are model-menu density, an
unexplained compact persona icon and permanent Yield. Direct Codex inspection
was previously denied; this pass makes no claim about its live behavior.

Two temporary actual-GPUI probes confirmed that multiline single-question
answers send only their first line and clear the draft; top-level questions
offer neither Stop nor close-question, and Escape leaves them running. Rendered
request cards overlap the long-draft information row by 4–4.5 px at 420/480 px.
Native mew checks also found Command-Z ineffective after Backspace and no
Undo/Redo items in the Edit menu. Both temporary probes and their selectors were
removed, leaving production code and the committed test suite unchanged.

The appended review records source/evidence links, scope limits, priorities,
heuristic scores and next actions. The HTML/JSX detector does not support native
Rust. No provider prompt was submitted. The QA app and owned daemon are stopped,
the draft is empty and the fixture is restored. Physical IME and VoiceOver were
not exercised.


# 2026-10-24 - peer-only collaboration presence

ClientAttached announcements now exclude the joining connection in both daemon
paths. This keeps presence limited to other clients after attach, disconnect and
reconnect, so desktop collaboration controls can depend on the peer count.

A real two-client Unix/WebSocket regression failed with a peer plus self before
the fix and passes afterward. It covers both disconnect directions and reconnect
with a fresh client identity. All 152 daemon tests pass, with the existing opt-in
browser integration test left ignored. Strict all-target daemon Clippy passes.


# 2026-10-24 - composer editing, questions and compact controls

Added draft-owned Undo/Redo with native Edit menu actions and Command-Z /
Command-Shift-Z. Text and Unicode selection restore together; typing and deletion
group, paste and replacements remain separate, and IME updates form one step.
Canceled compositions leave no empty undo step. History follows each chat,
including empty drafts with redo, and clears only after accepted submission.
Menu availability follows the active draft's history.

Single-question responses now retain internal paragraphs. Multiple questions
require exactly one nonempty line per answer, show inline validation and preserve
invalid drafts. Main and child questions expose scoped cancellation without
clearing text. Required actions measure the outer composer and keep an 8 px gap
above short, overflowing and expanded drafts.

The model picker uses retained variable-height rows, 24 px headers and 56 px
model options. Recents do not repeat in Other models. Arrow navigation skips
headers and reveals offscreen choices, Enter selects the highlighted identity,
and marked search text retains IME ownership. Compact persona controls have a
selected-value tooltip. Yield requires a peer; footer metadata wraps before
squeezing out the workspace path.

All 317 desktop tests and 152 daemon tests pass. Strict all-target desktop/daemon
Clippy, native desktop/daemon build and packaging, formatting, architecture and
generated-theme checks pass. Native isolated QA at a 420 px conversation width
in 480/800 px-tall windows confirmed the default layout, all three fixture models
fitting the short picker, arrow-key selection, Unicode Undo/Redo and native menu
availability. No provider prompt was submitted. The QA app and owned daemon are
stopped; the original fixture sizing, model and empty draft are restored.
Physical IME candidates and VoiceOver remain unverified.

## 2026-10-25: composer comparison and tiny-viewport crash

Reviewed the composer against the supplied Codex screenshot with fresh native
QA at 420/480/600 px conversation widths and 480/800 px window heights. The
current default typography and toolbar hold up. Remaining priorities are native
word/line editing, focus return after persona/permission choices, bounded
attachment height, stable model-picker geometry and fit checks after saved pane
restoration. Details and captures are in
`notes/gpui-codex-ux-review-2026-10-24.md`. These findings remain review work,
except for the crash below.

Eight wrapped attachments and a long draft exposed an abort: the transcript
scrollbar clamped a 28 px minimum into a 24 px viewport. Cap the minimum at the
actual viewport height. Two real GPUI regressions failed before the fix and
pass afterward. The crowded-shell test restores prior saved settings to avoid
leaking its resize state into later tests. All 319 desktop tests, strict
all-target desktop Clippy, native build/packaging, formatting, architecture and
generated-theme checks pass. The rebuilt native app survives the same eight-file
selection. Attachment height still pushes Send below a 480 px-tall window and
requires a separate layout fix. No provider prompt was submitted. The isolated
app/owned daemon are stopped and original fixture settings restored.

## 2026-10-25: composer editing, focus, attachments and picker stability

Added native word/visual-line/document movement, Shift selection and word/line
deletion with Undo and native input notifications. Modified navigation cannot
recall prompt history, and native composition owns its keys. Persona and
permission selection return typing focus to the draft.

Attachments now scroll within two rows with a measured overflow count/hint;
keyboard focus reveals removal buttons. Short-window tests preserve four
transcript lines and visible Send with eight files in expanded/collapsed drafts.
The model picker keeps search/effort positions stable while filtering, aligns its
measured effort controls through deferred redraw, marks the current model and
targets it on open. Typed searches still start at their first match.

All 325 desktop tests pass; final isolated picker rerun passes 3/3. Strict
all-target desktop Clippy, native build/packaging, formatting, architecture and
generated-theme checks pass. Native isolated QA confirmed editing/deletion,
immediate typing after choices, attachment scrolling/removal, expansion and
stable picker filtering at 480 px conversation width in a 480 px-tall window. No
provider prompt was submitted. The QA app/owned daemon are stopped and original
fixture settings restored. Details/captures are in the existing Codex UX review.
Physical IME candidates and VoiceOver remain unverified; saved narrow work-pane
fitting remains separate.

## 2026-10-26: workspace canvas and familiar chat concepts

Created an interactive design prototype outside the product source, using one
sample mew workspace with movable topic areas, ongoing chats, artifacts and
subagents grouped under their parent chat. Canvas and familiar chat views share
the same organization and drafts. Topic areas and structured topic lanes provide
two compositions to compare before selecting an implementation direction.

The prototype exercises artifact previews, topic moves, stop-and-archive and
explicit restoration. Archived chats retain their history; placed artifacts
remain available, and restoring a chat leaves its subagents stopped. These are
proposed interface behaviors, not changes to the application or daemon.

Browser checks passed for view switching, draft preservation, grouped subagents,
native drag-and-drop, topic selectors, previews, archive/restoration and local
follow-ups. Both views fit 320, 360, 420, 768 and 1056 px browser widths without
horizontal overflow. Light/dark and both compositions were visually inspected;
narrow header overlap was corrected and rechecked. No provider calls were made.

## 2026-10-26: familiar chat baseline and existing theme preview

Revised the design direction to a straightforward Codex-style chat workspace,
removing canvas and topic-lane controls from the proposed baseline. The new
standalone prototype keeps recent/pinned chats, inbox, archive/restoration,
grouped subagents, composer policy controls, attachments and the five workbench
surfaces. Preserving built-in/custom themes and existing runtime capabilities
remains a migration requirement; application implementation has not started.

The appearance preview resolves all 23 built-in palettes from the existing
manifest, including inheritance and token aliases. System appearance, explicit
theme overrides, syntax colors and terminal colors use those same tokens.
The manifest and generated theme outputs are unchanged.

Browser verification passed for every built-in palette, per-chat drafts/policy,
mentions, attachments, approvals/questions, search, rename/pin, new chats,
stop/archive and idle restoration. Conversation/workbench layouts fit 320,
360, 420, 768 and 1056 px browser widths. Long workbench content was corrected
to grow the preview instead of clipping. Light/dark, a named theme and narrow
views were inspected; final checks reported no JavaScript errors. No provider
calls or application/daemon changes were made.

## 2026-10-27: tabbed workbench beside the chat

Updated the familiar chat prototype with a right workbench that stays beside the
conversation. Its new-tab launcher opens changes, files, terminal, activity and
side chats, with an address/search field and suggested artifacts/pages. Files
open independently; grouped subagents open as side-chat tabs under their parent.
Each chat retains its own tabs, active selection and pane width. Collapsing the
pane keeps tabs available; closing its last tab returns to the chat. The pane
can expand and restore the conversation alongside it.

Browser checks passed for launcher/tool navigation, independent file tabs,
duplicate-tool reuse, local terminal/URL previews, browser history and address
validation, subagent follow-ups, draft retention, chat switching, keyboard tab
navigation, pointer/keyboard resizing and close/collapse/expand behavior. Layouts
fit 320, 360, 420, 620, 768, 920, 1056 and 1440 px browser widths; narrow layouts
stack the pane below the conversation. Light and existing named themes were
visually inspected, with no JavaScript errors. This remains a design prototype;
no provider calls, application implementation or generated-theme changes were
made.

## 2026-10-27: chat UI migration plan

Added `notes/cef-ui-migration-plan.md` with the proposed shared React/TypeScript
presentation in the packaged CEF runtime, a thin Rust host and preserved daemon,
provider/tool/session boundaries. The plan maps existing features to their owning
layers, preserves native/browser preferences and custom theme resolution, and
defines six delivery stages with acceptance conditions before switching defaults.

Direct subagent messaging is a first-version requirement. Its runtime stage
covers child-owned delivery, follow-up runs in the same conversation, receipts,
policy persistence, parent collection races and descendant cancellation. The
plan also identifies missing TS protocol operations, connection-owned PTY
semantics and the difference between metadata archiving and stop-and-archive.

Verified all 17 local source links, checked coverage of the requested features
and delivery stages, and ran `just theme-codegen-check` successfully. No product
code or generated assets changed; implementation remains a separate step.

## 2026-10-27: shared chat UI baseline inventory

Added `notes/chat-ui-baseline-checklist.md` with source and test ownership for
the existing desktop baseline, pending replacement acceptance cases, and the
bounded chat-plus-browser UI milestone. Direct subagent messaging remains a v1
requirement in the later runtime stage. The native interface remains available
until the complete baseline is accepted.

Verified the checklist's repository links and desktop recipe dry runs. The
inventory distinguishes inspected coverage from acceptance performed; unchecked
items do not imply replacement parity.

## 2026-10-27: embedded UI assets and trusted CEF application page

Extracted the web bridge's embedded asset serving into its library so the
desktop can serve the same compiled React assets from an ephemeral loopback
listener. Added a CEF application-page binding restricted to its exact browser,
main frame and local origin, with cancellable one-shot replies and a separate
request context. External pages cannot use the binding or replace the app.
Renderer handlers are retained across callbacks. Hidden-page updates preserve
the active browser, and the native accessibility tree composes visible CEF roots
with the host's existing children.

Verified real TCP asset/bridge tests, 11 browser-host tests, 14 supervisor tests,
19 CEF library tests plus the helper lifetime test, and the real hidden AppKit
editing/accessibility harness. One existing opt-in CEF parser test remains
ignored without its runtime environment. Strict workspace Clippy, formatting
and architecture checks passed. The package opened the React app through the
native binding and displayed a real external browser page; final native window
acceptance is recorded separately from these component checks.

## 2026-10-27: web streaming wire compatibility and browser receipts

Corrected the TypeScript part model and store to use the daemon's flattened
part identities. The native smoke exposed that synthetic fixtures had used a
nested `base` shape, causing real streamed assistant text to fail before
rendering. The regression now feeds canonical JSON events through the store and
message component. Added scoped browser registration/revocation operations and
matching acknowledgement promises for selecting retained native pages.

Verified all 32 client tests, the client build and the complete 142-test React
suite. Tracked client distribution files were regenerated. No Rust protocol
format changed.

## 2026-10-27: neutral Codex-style palettes

Added `codex-dark` and `codex-light` to the shared theme manifest and browser
inventory. These provide neutral surfaces for the closer Codex presentation;
existing palettes and semantic aliases remain available. Generated the Rust and
CSS outputs through theme codegen.

Verified the palette regression, including unchanged original dark-theme
colors, and `just theme-codegen-check`. The new desktop shell selects these
palettes only when there is no saved light/dark preference.

## 2026-10-27: packaged React desktop host

Added the opt-in `--web-ui` shell using the shared CEF runtime and embedded web
assets. The host bootstraps the local daemon URL and resolved installed themes,
persists appearance choices, and positions retained external browser pages from
validated chat/tab-scoped DOM bounds. Native menus forward navigation commands
to React. Desktop recipes build the client and UI before embedding their assets.

Moved the CEF pump outside the GPUI app borrow because native menu validation
can re-enter GPUI. The application-page Edit menu routes Undo/Redo through the
native responder chain. Existing native rendering remains the default.

Verified all 334 desktop tests with isolated state and serial execution, the
real AppKit editing/Undo/Redo/accessibility harness, and debug packaging. The
actual package streamed a daemon reply beside an editable native browser page.
Full IME, shortcut, resize, remote-profile and native accessibility acceptance
remains tracked in the baseline checklist.

## 2026-10-27: familiar chat UI and corner summary

Matched the supplied Codex references with a compact notifications sidebar,
system typography, neutral message bubbles, a centered composer and a flat
tabbed-workbench launcher. The home composer creates an actual daemon chat.
Drafts, attachments and workbench tabs retain their chat ownership. The desktop
browser uses retained native CEF pages and scoped registration receipts rather
than a preview iframe. Shared semantic theme variables also color cached code.

The corner summary opens independently of the left sidebar and workbench. It
shows selected-chat changes, subagent status, background processes and pinned
sources, and selects their existing detail surfaces. Added the popover through
the shadcn CLI. Corrected the shared sidebar active marker so inactive chats
are not highlighted. Renamed the prototype header to ConversationHeader.

Verified all 161 UI tests and the production build. Packaged smoke completed a
real daemon/fake-provider turn while editing an external page, opened the
summary and entered its subagent detail tab. Recorded screenshots and the
remaining acceptance work in `notes/chat-ui-baseline-checklist.md`. The current
milestone stops at the UI; direct subagent messaging and full migration parity
remain required before replacement release. The build retains its existing
large-chunk warning.

## 2026-10-27: keep activity in the corner summary

Removed Agents and Jobs from the new-tab launcher. Its remaining tools are
Changes, Terminal, Files and Review; subagent and background-process details
remain accessible through the summary. Kept the launcher inventory in display
order so rendering no longer filters or sorts it.

The regression failed before the change for both the empty workbench launcher
and an explicit new tab. All 22 related launcher, summary and navigation tests
passed afterward, along with the production UI build and debug packaging.


## 2026-10-27: integrate the header and keep the summary inside chat

Reclaimed the separate native titlebar row for the React pane headers. Trusted
app CEF drag regions now drive native macOS window dragging, with no-drag
controls, ordered region subtraction, resize/visibility handling and lifecycle
invalidation. External browser pages receive no native drag overlay.

The summary appears automatically inside the chat pane when that pane has room,
before the tool/browser divider. A resize observer follows the actual chat
width, so window width alone cannot pin it beside a narrow conversation. The
compact summary stays in the chat header. Shared summary content retains real
activity and opens the existing detail tabs. Improved sidebar search/disclosure
and empty states, tab visibility, narrow split bounds, browser menu dismissal
and native-page occlusion for portaled menus. Header controls reserve space for
the macOS traffic lights in expanded and collapsed navigation.

Verified the 190-test React suite and production build, 334 isolated serial
desktop tests, 20 CEF library tests and the real AppKit editing/AX/drag harness.
Generated themes and debug packaging pass. Packaged screenshots cover light and
dark themes, browser editing and menus, split resizing, collapsed navigation,
and automatic summary placement inside the chat pane. Full baseline acceptance
remains open in `notes/chat-ui-baseline-checklist.md`.


## 2026-10-27: polish the composer and message controls

Model and persona pickers use the existing shadcn radio menus for keyboard
navigation, viewport bounds and focus return. Model/thinking updates expose
pending and retryable failure states and discard late results after navigating
to another chat. Restored multiline drafts resize immediately. A successful
pending send preserves newer text and attachments, while send errors remain
scoped to their original chat. The compact composer retains accessible
permission context while allowing long model/persona labels to truncate.

Message actions share a quiet copy/details row. Tool cards use their available
width, wrap metadata and filenames, preserve full input summaries and use the
shared semantic status colors. Copy controls announce success and retryable
failure. Verification includes regressions for delayed send results, restored
drafts, picker keyboard/failure behavior, tool disclosure and clipboard errors.
The full 193-test React suite and production build pass. Packaged photos cover
the composer and model menu in narrow and wide light/dark windows.


## 2026-10-27: retain browser visibility beside chat popovers

The compact chat summary no longer blanks a browser in the neighboring pane.
Native browser occlusion checks actual overlay bounds; non-overlapping menus
and popovers leave it visible, while overlapping overlays and workspace-blocking
modal dialogs still hide it. Three added regressions cover both non-modal
roles, transitions into overlap and a modal outside the browser bounds.

The regressions failed before the fix. All 193 React tests and the production
build pass afterward. Rebuilt and packaged the desktop app, then photographed
the compact summary beside a real retained browser and checked that browser
tools still hide/restore native content. No runtime or baseline expansion.


## 2026-10-27: animate chat summary transitions

The pinned summary slides and fades over the existing 180ms motion token on
entry and exit. Its retained shell becomes inert and hidden to accessibility
immediately on close, while visibility settles after the exit transition.
Chat columns move from their measured visual positions using transforms,
including during a reversal, so the transcript is laid out once per change.
Initial layout and divider interaction stay immediate. Reduced-motion mode
skips movement and cancels running column animations when the preference changes.
Focus follows the summary between its pinned card, compact trigger and open
popover without dropping to the document body.

Verified the 194-test React suite and production build, then rebuilt and
packaged the desktop app. A slowed browser inspection confirmed intermediate
column transforms and completed hidden/inert exit state; normal 180ms timing
was restored. Packaged smoke covered summary entry/exit, direct divider resizing
and retained browser input through pane close/reopen. Photos are
`mew-motion-01-compact.jpg`, `mew-motion-02-expanded.jpg` and
`mew-motion-03-summary-browser.jpg` in this task's visualization folder.


## 2026-10-27: animate browser and tool pane transitions

The workbench now opens and closes over the existing 260ms panel motion token.
The outer resizable panels animate their actual flex sizes, so retained native
browser bounds follow the same geometry. Closing retains visual contents until
both panel transitions settle, while logical activity, DOM input, shortcuts and
browser tool registration stop immediately. Native external pages use a
transparent input shield, reject focus and leave the composed accessibility
tree during exit; reopening restores the same page. The trusted app header's
drag regions are unchanged.

Quick reversals ignore stale completion callbacks. Reduced motion settles
immediately, including a live preference change. Initial layout, StrictMode
effect replay and direct divider interaction remain immediate. Regressions
cover these paths, retained visibility, input/registration handoff and native
focus/accessibility restoration.

Verified all 201 React tests and the production build, 335 isolated serial
desktop tests, 21 CEF library tests, 11 browser-host tests and the real AppKit
editing/accessibility/input harness. Debug packaging passed. Browser inspection
confirmed intermediate panel widths, reversal and direct pointer resizing.
Packaged smoke used the isolated daemon and deterministic fake provider. It
covered toolbar/header close and reopen, keyboard divider
resizing, Files and browser tabs, retained chat drafts and browser form input,
and native editing after reopening. Photos `mew-pane-01-closed.jpg` through
`mew-pane-06-chat-browser.jpg` are in this task's visualization folder.

QA follow-ups: native window dragging returned AXError.attributeUnsupported in
the computer-use harness this pass, so that interaction was not reverified.
Editing the host contract during Vite hot reload re-executed createRoot and
invalidated the theme context; a full reload cleared that development-only
failure. The packaged build does not use Vite hot reload. Files watching in the
non-Git QA workspace also surfaced git-status errors; the real file listing
and pane close/reopen still worked.

### 2026-10-27: isolated browser composition comparison

Added a shared React/shadcn composition harness under
`mew-web-ui/prototypes/composition`, an independently packaged Electron 45 host
under `prototypes/browser-composition`, and a standalone CEF OSR example under
`native/cef-host/examples/composition.rs`. Production UI, daemon and generated
themes are unchanged. The fixture is an actual browser document that refuses
iframe embedding. CEF publishes BGRA frames to a DOM canvas and forwards input;
Electron uses a DOM webview with native guest input.

Packaged Electron smoke verified translucent app overlays, dropdown click
isolation, resize/fade under an overlay, retained state through close/reopen,
page/nested/workbench scrolling, editing and Unicode paste, native select,
Escape focus return, guest keyboard traversal, browser-to-chat copy/paste and
light/dark theme rendering. Photos `composition-01-windowed-live.jpg` through
`composition-07-electron-light.jpg` are in this task's visualization folder.

CEF startup now loads the app and fixture with HTTP 200 and produces native OSR
frames. Fixed prototype lifecycle/pump handling and matched the existing host's
mock-keychain policy after a native trace found profile initialization blocked
in SecItemCopyMatching. The real CEF command-line regression passes for default
and explicit system-keychain settings. Packaged CEF visual/input checks remain
pending because the Mac locked. Native IME candidate geometry and canvas
accessibility are explicitly unimplemented; there is no CEF performance verdict.

Verification: 9 UI tests, 5 Electron tests including real package/signature
verification, 7 ordinary CEF tests, the separate native keychain regression,
TypeScript check and prototype production build pass. Both disposable app
signatures verify. Reproduction steps, evidence boundaries and the provisional
host assessment are in `prototypes/browser-composition/README.md`.

### 2026-10-27: completed native browser composition pass

Resumed packaged CEF checks after the Mac was unlocked. Verified a live browser
under translucent app overlays and dropdowns, click isolation, resize/fade,
retained browser/chat state through pane transitions, independent page/nested/
workbench scrolling, the painted select popup and light/dark themes. Native
window close now exits 0. Photos `composition-08-cef-overlay.jpg` through
`composition-17-cef-composed.jpg` record the CEF checks.

Added real HTTP regressions after macOS accepted sockets retained nonblocking
mode and could close before Chrome sent its request. Accepted connections now
use blocking reads on separate workers. Corrected OSR's close callback and
forwarded Enter's required character event; final native textarea smoke confirms
newlines and Unicode paste. Removed the failed attempt to reuse GPUI shortcut
registration in the standalone window, including its AX regression. Temporary
startup/resize tracing is gone.

The comparison is complete with explicit input gaps: CEF canvas keyboard exit,
reliable focus handoff, app editing shortcuts, guest accessibility and native IME
geometry remain unimplemented. These are not claimed as passing. At a fixed
691x758 frame, the CPU/HTTP path moved about 125.27 MB/s; paused native frame/body
counters stayed unchanged. Spot CPU/RSS numbers are recorded with debug-build,
copy/polling and shared-memory accounting caveats in the report. They do not
establish a general CEF performance limit.

Recommendation: use Electron for the desktop shell while retaining the Rust
daemon, protocol and theme system. No production migration was performed.
Verification: 10 CEF tests pass, alongside the unchanged 9 UI and 5 Electron
tests. The final bundle signature verifies and both corrected native runs closed
successfully. The native keychain regression remains an explicit runtime check.

### 2026-10-27: opt-in Electron chat/browser UI milestone

Added `apps/mew-electron` around the shared React UI and a headless
`mew desktop-host` support process. Rust retains daemon supervision, sessions and
theme resolution/storage. The app uses a stable private origin and isolated
external browser Session, lazily creates visited guests, and retains them through
pane/tab/chat navigation. New debug/release recipes package the pinned runtime,
Rust binary and standalone agent-browser without CEF. The native app stays the
default; full baseline acceptance remains pending.

Extended the milestone at the user's request to fix browser automation. Exact
CDP target pinning alone did not route Chromium keyboard input reliably between
embedded guests. Fill/Press now require an acknowledged per-operation focus
preflight for the live selected guest. The daemon advertises that capability;
the client rejects older daemons before registration and waits for fresh session
confirmation after reconnect. Hidden/stale/revoked pages cannot pass preflight.

Verified real packaged chat turns with the fake provider beside two tabs,
daemon-to-guest Unicode fills without changing the other guest or chat draft,
overlays, retained input across pane transitions, keyboard resizing, scrolling,
light/dark themes and persisted palette choices. App shutdown reaped its children
and preserved the attached daemon. Photos 22-25 and resource spot sample 26 are
in this task's visualization artifacts. Pointer dragging was unavailable through
native automation; native IME and sustained resource acceptance are still open.

Verification: 212 UI, 40 TS client, 29 Node host, nine packaging (including real
signed builds), five Rust support-process, 126 protocol, 45 client-core, four
client-local, 19 browser, four daemon browser and one daemon capability Ping
tests passed. Existing opt-in Chrome tests were not run. Client/UI builds,
affected all-targets and workspace clippy, formatting, architecture and
generated-theme checks passed with commit hooks enabled. See
`apps/mew-electron/README.md` and the updated migration/checklist
notes for commands, evidence boundaries and the remaining first-release work.

## 2026-11-17: Electron and shared web UI integration

Merged the Electron desktop shell branch with current main, preserving the native
GPUI desktop as the default while the migration checklist remains open. The
Electron browser rejects daemon-control traffic across aliases and disables
browsing when a daemon uses port 80 or 443. Scoped prompt receipts, session
attachment handling, and guest ownership protect conversation and browser state
across disconnects and rapid switches. The bridge builds without prebuilt web
assets and release jobs build the production assets before embedding them.

Resolved the terminal selection and light-theme merge conflicts, corrected
ephemeral daemon probing and work-tab scrolling, and documented the temporary
config directories required by desktop tests. Verified the isolated full Rust
workspace suite, workspace clippy and formatting, architecture and theme checks,
51 TypeScript client tests, 218 UI tests, 30 Electron host tests, production web
and site builds, and three bridge subprocess tests. The Electron signed-package
test is opt-in and was not rerun.

## 2026-11-18 Session recovery and transport hardening

Serialize session metadata changes and replace the metadata file atomically.
Recover complete JSONL messages after interrupted appends. Scoped submissions
now persist input and request identity before acknowledgement, and daemon and
one-shot writers share a per-session ownership lock.

Restore the active response prefix on attach, index transcript records for
bounded page reads, and reserve a history slot alongside the live socket queue.
Web and Electron reattach before enabling submission, reconcile uncertain
receipts, load older pages, and apply deletion only on a matching confirmation.
The browser bridge and native desktop relay enforce local origin boundaries.

Budget provider requests against their assembled context and retain a bounded
set of explicit user excerpts across compaction. Preserve the clear boundary
on restart. Lock workspace dependencies and build embedded React assets before
the release binary.

Verified focused storage, agent, daemon, transport, and web-client suites,
the desktop-host subprocess suite, and the actual daemon/bridge round trip.
Also verified React production assets and the Electron support and policy
tests. The packaged Electron guest and CEF window flows remain separate
release checks.

## 2026-11-18 Provider and child turn completion

Race provider startup and fallback against cancellation. Keep fallback
attempts visible as retry status. A provider must confirm tool use and
complete its function arguments before tools can run. On interruption,
save the partial reply and report failure. Send the saved response cost
through the live event and telemetry paths.

Apply the child deadline while waiting for events and during a schema retry.
Cancel the child and allow bounded cleanup before reporting a timeout.
Verified 212 agent tests and 98 provider adapter tests, including the
interrupted-stream fixtures and the successful tool continuations.

## 2026-11-18 Durable context reset

Commit the clear marker before resetting live model context. A failed
transcript commit preserves the current context and returns an error.
The TUI waits for the daemon's reset event before clearing its display.
Verified the persistence failure and restart cases, 115 daemon tests,
12 session tests, and all 30 TUI dispatch tests.

## 2026-11-18 Guidance for running subagents

Scope guidance and receipts to an attached parent, its direct child, and a
request ID. Save guidance at the child's next provider request boundary.
A successful final reply can continue with guidance within the same turn and
time limits. Keep both replies in the transcript and return the guided result
to the parent. Look up saved receipts after the child finishes.

Verified 215 agent tests, the focused guidance tests after the retirement fix,
127 protocol tests, and 117 daemon tests.

## 2026-11-18 Subagent conversations in Electron

Open an agent's transcript from the Agents pane and send guidance to a running
child. Keep drafts scoped to the parent and child. Check uncertain receipts
after reattachment and reuse the request ID when retrying unchanged text.
Load the transcript renderer on demand. Finished children can be viewed while
listed, and reopening them for follow-up still needs saved child policy.

Verified 51 SDK tests, 220 React tests, TypeScript checks, and the production
renderer build. Electron host tests and real guest isolation passed. The
native package and pinned browser input tests require agent-browser 0.34 or
newer. The installed version was 0.31.2.

## 2026-11-18 Foundation integration with main

Merge the session and transport changes with main's attachment safeguards,
guest restrictions, pinned dependencies, and CEF setup. Regenerate the tracked
SDK. Keep the parent's subagent result limited to the final reply. Drain the
last allowed turn through tool completion and give schema correction the
remaining turn budget.

Require CI's daemon and bridge round trip, and isolate the fixture's state and
daemon status file. Verified 242 agent tests, 12 session tests, 63 SDK tests,
230 React tests, the production renderer and site builds, and all five
bridge subprocess tests. Real Electron guest isolation and browser input
passed with agent-browser 0.34.0.

Close only open inherited descriptors during daemon startup. Mark the
supervisor's inherited descriptors close-on-exec to preserve launch errors.
A Node-spawned desktop host reached readiness with an unlimited macOS
descriptor limit, owned its daemon, and shut down cleanly at EOF.

Verified the signed Electron debug bundle with a deterministic provider. The
app reopened its parent connection, checked the guidance receipt, and the
running child received the message once across a forced disconnect.

Make plugin fixtures honor the Cargo target directory and build their examples
with the lockfile. The full macOS workspace suite passed 2,856 tests with five
ignored. Workspace Clippy, formatting, architecture, and theme checks passed.
Local macOS checks used the library built from the pinned Ghostty revision
after the local Zig linker failed.

### 2026-11-19 TUI compaction notice order

Render compaction notices where they occur in the transcript and record the
actual header row for mouse clicks. Verified the ordering and hit-test
regression with the full TUI suite.

### 2026-11-19: Garden homepage, docs palette, and share image

The Astro homepage now uses Jianghu's landing markup, assets, and live
garden runtime. Its calls to action open the installation docs. Starlight
shares the landing palette for its light and dark surfaces, links, code
blocks, and navigation. The homepage advertises a 1200 × 630 Open Graph
image with the large headline and garden.

Verified the frozen workspace install, all 110 Jianghu tests, and the Astro
production build with its two smoke tests. Checked garden controls, the
homepage-to-docs link, both docs themes, and the served share image.

### 2026-11-19: Tilt shift on the Mew homepage

The depth-of-field pass now follows the camera target when a chapter frames
the garden off-center. The homepage uses a wider aperture at its overview
and reaches the existing blur cap within its own zoom range.

Verified 111 Jianghu tests, TypeScript, the Astro production build and smoke
tests, and the overview and close-up in the browser.

### 2026-11-19: Stronger depth blur on the Mew homepage

Raised the homepage's maximum blur radius from 3.6 to 6.4 CSS pixels.
Verified 112 Jianghu tests, TypeScript, the Astro build and smoke tests,
and the wider blur in the hero and a close-up.

### 2026-11-19: Lighter mobile rendering on the Mew homepage

Capped the compact and touch homepage's render scale at one pixel per CSS
pixel and the water capture at 512 pixels on its longest side. The depth
pass uses eight blur samples with the same focus and radius as desktop.

Verified 113 Jianghu tests, TypeScript, and the Astro build and smoke tests.
Checked the hero and chapter scroll at 390 × 844 in the browser.

### 2026-11-19: Adaptive mobile garden quality

The mobile homepage now reduces canvas and water-capture resolution in
steps when frame delivery slows. It restores one step after six seconds
of steady frames. Both lower tiers keep the same depth-of-field profile.

Verified 116 Jianghu tests, TypeScript, and the Astro build and smoke tests.
Simulated sustained load at 390 × 844 in the browser and confirmed the
canvas reached the lowest tier and recovered to full mobile resolution.

### 2026-11-19: Garden still and smaller homepage model download

The homepage shows a desktop or phone still from the default garden camera
before JavaScript runs. The live garden takes over after its first frame.
The still remains visible if the model fails to load.

The static build also emits a lossless 736 KB gzip of the 4.08 MB garden
model. Browsers with decompression support use it first and can fall back
to the original GLB.

Verified 116 Jianghu tests, the Jianghu build, and four Astro smoke tests,
including exact model decompression. Checked both stills, the first-frame
handoff with a five-second delay, and the failure fallback in the browser.

### 2026-11-19: Crossfade into the live garden

The still fades out over 120 ms after the first live garden frame. The
handoff is immediate with reduced motion. If WebGL loses its context, the
still returns immediately.

Verified the opacity transition and control availability in the browser,
along with 116 Jianghu tests, TypeScript, and four Astro smoke tests.

### 2026-11-19: Mew theme for Starlight docs

The docs use Starlight's page frame and shared desktop and mobile menu
with a Mew masthead, article titles, and the homepage's fonts and palette.
Installation leads into Quick Start. Removed Lucode and the separate
drawer and sidebar theme overrides.

Verified a frozen install, all six site smoke tests, and the same set of
docs routes. Checked both color modes, Pagefind results, and mobile
navigation in the browser.

### 2026-11-19: Shared lander and docs chrome

The docs header shares the lander's wordmark, typography, horizontal
spacing, and buttons. It uses Starlight's search, theme selector, and
mobile menu. The sidebar and mobile navigation sit on the raised Mew
surface, with the table of contents on the article surface.

Verified seven site smoke tests, 116 Jianghu tests, both Jianghu build
formats, and the desktop and phone layouts in light and dark mode.

### 2026-11-19: Public Mew Homebrew tap

Published `mewcomputer/tap` with a formula for the November 18 nightly.
The formula uses a dated prerelease in the tap repository with verified
archives for both macOS and Linux architectures. Updated the install
guide and formula publishing instructions to use the new tap.

The installer and formula generator now follow GitHub asset redirects over
HTTPS. Verified all published asset checksums, installed the public tap on
Apple Silicon in an isolated Homebrew prefix, and installed the nightly
with the shell script in a temporary directory. Seven site smoke tests passed.

### 2026-11-19 Electron guidance in the public docs

Preserved both sets of journal entries when merging main. The subagents guide
now covers opening a child transcript, sending guidance, and checking delivery
after reconnecting. Verified the frozen install, production site build, all
seven site smoke tests, and the new section in the rendered guide.
### 2026-11-19: Automatic nightly Homebrew updates

The Nightly workflow now publishes a versioned Homebrew snapshot after
updating the rolling nightly. The tap checks for new snapshots twice an
hour and updates the formula without cross-repository write credentials.

Ran the publisher with the last successful nightly and verified that the
hosted tap workflow pushed the generated formula. An isolated Apple
Silicon Homebrew install upgraded from 0.2.0-pre.20261118 to
0.2.0-pre.20261118.142. Formula tests and seven site smoke tests passed.

### 2026-11-19: Fixed-size Mew navigation

The homepage and docs headers use a fixed 60-pixel bar, 25-pixel wordmark,
and 40-pixel button. Verified the same dimensions at 390, 1280, and 2560
pixels in the browser, along with the docs mobile menu and both builds.

### 2026-11-19: Nightly install picker

Added a shared install picker to the homepage and installation guide.
Homebrew and the shell installer select the platform automatically. The
Linux choice shows the glibc requirement.

Verified eight site smoke tests, the Jianghu build, the phone layout, and
both clipboard commands in the browser.

### 2026-11-19: Install picker defaults to the visitor's platform

The homepage and install guide preselect Linux for desktop Linux browsers
and use macOS as the fallback. Both platforms remain selectable. Verified
ten site tests and switching on both pages in Chrome with macOS, Linux,
and Android browser settings.

### 2026-11-19: Public documentation audit

Checked the public guides against the implementation and current nightly.
Updated install, client setup, session behavior, provider routing, permissions,
and development references. Added a docs overview and a macOS desktop guide.
CI now checks that every public guide builds, appears in the sidebar, ships
as raw Markdown, and links to existing pages and headings.

Verified all 38 guides, the seven external links, the Apple silicon nightly
installer, configuration examples, and both TUI capture modes. The site,
Web UI, Web client, Electron unit tests, and Jianghu build passed.

### 2026-11-19: Codex sign-in smoke test

Signed in through the browser with the published macOS nightly, verified OAuth
status, received a real Codex reply, and signed out using an isolated config.
The provider guide now shows the success messages and names a Codex model for
the first prompt. All 12 site tests passed.

### 2026-11-19: iOS pairing smoke test

A clean iOS build stops in netdev and netwatch with the locked libc. In a
temporary checkout, mio 1.2.4 and libc 0.2.189 let the current app build.
Verified initial invite pairing in the iOS 26.4 simulator, reproduced the
reconnect failure that follows invite consumption, and verified recovery by
removing the saved machine and re-adding its Node ID. The remote daemon
rejected new-chat creation because the app sends `client_kind=mobile`.
Updated both iOS guides with the observed limits. All 12 site tests passed.

### 2026-11-19: Homepage scroll performance

Cached chapter layout between resizes and skipped renders for unchanged
camera poses. Desktop now adapts garden resolution and water capture size
as phones do. Kept the tilt-shift radius and reduced the sampling cost.
The garden still takes over if live rendering repeatedly stalls at the
lowest tier or WebGL cannot start.

Verified 119 Jianghu tests, the Jianghu build, and 12 site tests. Chrome
with 4× CPU throttling rendered 481 scroll frames over eight seconds with
no gaps over 50 ms, compared with 474 frames and two such gaps before.
Forced software rendering improved from 11 to 121 scroll frames on the
same path and switched to the still. Also checked chapter scrolling,
garden controls, and the install picker at a 390 px viewport.

### 2026-11-19: Python code mode

Added an opt-in Python tool mode with global and per-model settings. Python
state survives calls and idle session reloads. Nested tools use the existing
permission and agent dispatch paths. macOS Seatbelt and Linux Bubblewrap
provide optional isolation; unrestricted Python is treated as dangerous.

Verified the agent, config, subagent, and daemon session tests; macOS and
Linux isolation including virtual environments and child cleanup; and a live
Codex run that read a file through the tool bridge and fit a scikit-learn
regression across Python calls. The sandbox made joblib run serially. The
documentation site tests and workspace clippy also passed.

### 2026-11-19: Follow Codex tool-mode metadata

Codex models marked `code_mode_only` now default to Python code mode. Explicit
per-model and global settings take precedence; other models retain direct
tools unless configured otherwise. Verified catalog, config, agent, subagent,
daemon reload, and documentation tests. A live Codex run used Python with no
explicit mode setting and returned the expected result.

### 2026-11-19: MCP tools in Python code mode

Mew now discovers configured stdio and streamable HTTP MCP servers at startup
and makes their tools available in direct and Python modes through the existing
permission path. Project settings override global entries. Shared connections
handle concurrent sessions, cancellation, structured results, and images.

Verified the MCP and Mew tests, documentation site tests, real filesystem and
grep.app servers, and a live Codex-to-Python-to-grep.app run. Context7 connected
and listed its tools, but its anonymous quota prevented a live tool call.

### 2026-11-19: Code mode and MCP review fixes

Hardened MCP permissions, deadlines, cancellation and reconnection, and kept
server discovery within frontend startup budgets. Subagents inherit secret
redaction and forward Python-mode progress. Python now resolves configured
executables on the daemon PATH and keeps threaded output within its cell.

Verified agent, MCP, desktop startup, permissions, and documentation tests,
Linux and macOS Python isolation, live filesystem and grep.app servers, and a
Codex-to-Python MCP run.
Idle Python workers still retain state until their session is deleted or the
daemon exits.

### 2026-11-19: Bound idle Python workers

Python workers now stop after one hour idle or when the daemon's idle-worker
LRU exceeds its configurable limit, defaulting to three. Running calls and
approval waits remain protected. The next Python call reports state loss before
running, while chat history and workspace files remain intact.

Verified real Python process termination, LRU recency and zero capacity,
active approval waits, reaper cleanup, session reload, config parsing, and the
agent, daemon session-lifetime, and documentation tests.
The state-loss notice is retained for the lifetime of the daemon.
Python-focused tests also passed on Linux with Bubblewrap.

### 2026-11-19: Harden code mode and MCP lifecycle

Restricted personas and subagents now run Python in isolation, and worker
policy changes stop incompatible cached workers. Python uses the session
workspace and redacts results and worker diagnostics.

MCP preserves resource results and errors, handles server pings, limits HTTP
redirects to the same origin, and closes sessions during cancellation and
shutdown. Desktop-owned daemons get a bounded graceful shutdown. State saves
now replace files atomically while preserving symlinks.

Verified the focused agent, configuration, MCP and supervisor tests, the
JavaScript suites on Node 24 and 26, and daemon shutdown against a real MCP SDK
server. The wider verification is in progress.
### 2026-11-19: Homepage copy pass

Updated the hero and chapter copy with examples from the terminal client,
including test output, diff review, personas, and approval prompts. Matched
the metadata and social card to the new headline.

All 12 site tests passed. Checked the hero and install link at 390 and
1280 pixels and inspected the 1200 × 630 social card.

### 2026-11-19: Restore the homepage's original voice

Restored the headline, section headings, and primary action. The body copy
adds examples from Mew while keeping the original page structure. Restored
the matching share card and updated its description.

All 12 site tests passed. Checked the hero and install link at 390 and
1280 pixels.

### 2026-11-19: Restore the original homepage body copy

Restored the original descriptions and gave sections 4–6 new headings.
Verified that the paragraphs match the original and all 12 site tests pass.

### 2026-11-19: Add examples to the homepage copy

Added one sentence each about tracing a failing test, asking before a push,
and using a release skill. Verified the original wording and all 12 site tests.

### 2026-11-19: Expand the subagent and persona examples

Added short examples of finding API callers with a subagent and switching
from planner to builder after reviewing a plan. Verified the built copy
and all 12 site tests.

### 2026-11-19: Shorten the homepage subtitle

Kept the sentence about choosing a model, instructions, and tools. Verified
the built hero and all 12 site tests.

### 2026-11-19: Name the homepage customization options

The hero subtitle now names skills, personas, and experimental plugins.
Verified the built subtitle and all 12 site tests.

### 2026-11-19: Move the homepage into Astro

The published homepage now owns its copy and markup in `index.astro`.
Astro renders the install picker and binds the garden assets directly.
Jianghu's standalone preview remains available separately.

Verified equivalent rendered markup and copy, all 12 site tests, the
Jianghu build, and the mobile hero and install link.

### 2026-11-19: Verify code mode and MCP on current main

Merged current main into the feature branch and fixed a stale homepage test.
Session writer leases now unlock explicitly so a briefly inherited descriptor
cannot delay the next writer.

Verified the full isolated Rust workspace suite, JavaScript suites, site tests,
subprocess end-to-end tests, and the optional iroh build. Linux tests covered
Bubblewrap, restricted personas and subagents, MCP, configuration, and session
leases. A real MCP SDK server received session deletion on SIGINT and SIGTERM.

### 2026-11-19: Test code mode with live models and MCP

Ran isolated Python code mode through the real `mew run` path with Codex and
Hy, an actual filesystem MCP server, and two Wine Quality analysis tasks. All
four artifacts matched independent numerical references. The runs exposed a
large-output token cost and recoverable Hy tool-input errors.

Fixed OpenCode Go's noninteractive session identity and added an opt-in live
provider regression. Verified the failure against the real API before the fix,
the live check and session identity after it, both Hy task reruns, and the
noninteractive MCP-discovery interruption test.

### 2026-11-19: Stream structured noninteractive events

`mew run --format jsonl` emits model responses, tool calls, nested Python tool
calls, permission decisions, subagent lifecycle and a final usage summary.
Tool results report text sizes without copying their content into the stream.
Configured secret words are redacted from structured errors.

Verified JSONL success and failure paths, nested tool success and failure,
secret redaction, live model runs, 720 CLI/agent/daemon tests, Linux agent tests
with Bubblewrap, clippy, architecture checks and documentation tests.

### 2026-11-19: Add a reusable evaluation runner

Added a manifest-driven runner for model and tool-mode matrices, repeated runs,
isolated Mew state, real MCP servers and external artifact checkers. Results
include JSONL events, transcripts, JSON and CSV summaries, and binary hashes.
The example uses a small attributed Wine Quality sample and a filesystem MCP
server.

Verified runner validation, checker failures, credential handling and process
cleanup. Live Codex and Hy MCP runs passed, as did a separate Codex comparison
of full code mode and direct tools. A live turn-limit failure retained its usage.
The deterministic runner tests also run in CI and through `just test-evals`.

### 2026-11-20: Fix persistent shell completion framing

Persistent shell commands now complete when stdout lacks a trailing newline,
while retaining their output and exit status. Added shell-session and bash-tool
regressions, including a follow-up command in the same session.

Verified the `mew-tools` test suite, workspace formatting, and crate clippy.

### 2026-11-20: Default DeepSeek models to code mode

DeepSeek model IDs now default to Python code mode across providers. Explicit
global and provider-qualified model settings still take precedence.

Verified the full `mew-agent` test suite, workspace formatting, and crate clippy.

### 2026-11-20: Retain Python sessions for model defaults

The daemon now shares the Python worker cache when model defaults can enable
code mode, including after switching to a DeepSeek model.

Verified the daemon suite and Python state across unload and reattachment.

### 2026-11-20: Show nested Python tools in the TUI

Python cells display their source and nested tool activity, including permission
failures. Nested call details persist outside the model-facing transcript and
replay while a turn is active. Protocol revision 4 carries the live events.

Verified the affected Rust suites, TUI frames and reconnect/cancellation paths,
provider request builders, TypeScript client, and a live Hy permission denial
through the daemon with history reattachment.

### 2026-11-20: Restore tool activity after TUI reattachment

Replayed the current tool state when attaching during a turn and rendered saved
output, diffs, and errors from tool history. Verified the TUI and daemon suites,
and used live Hy TUI sessions to check nested reads, write approval and denial,
reattachment during approval, and restored Python output.

Separately observed: the `mew chat --connect` help advertises a `ws://unix:`
URL, but that URL failed hostname resolution in a live attach attempt. TCP
attachment worked.

### 2026-11-20: Connect the TUI over Unix sockets

The shared local transport accepts the documented `ws://unix:/absolute/path`
form and rejects relative socket paths. Verified the transport tests and a real
TUI attachment over a daemon's Unix socket.

### 2026-11-20: Stop TUI-owned daemons on exit

The TUI starts its daemon as an owned child on a private Unix socket, and
stops and reaps it when the TUI exits. Explicitly attached daemons remain
independent. Verified real TUI lifecycle tests, MCP subprocess cleanup, and a
live code-mode background shell job that stopped with the owned daemon.

### 2026-11-20: Harden TUI shutdown

Handle termination and hangup signals through the TUI cleanup path, keep the
owned daemon outside the terminal's process group, and place its private socket
under a short temporary path. Persistent shells now stop their process group on
shutdown or timeout. Verified the TUI lifecycle, shell and CLI tests, including
terminal restoration, MCP cleanup during startup, long temporary paths, and a
live foreground command stopped by `/quit`.

### 2026-11-20: Finish TUI startup shutdown handling

SIGINT, SIGTERM, and SIGHUP now interrupt daemon startup and client setup.
The owned daemon uses the configured temporary directory when its socket path
fits, falling back to a short path otherwise. Verified the CLI and lifecycle
tests, stalled handshakes and startup signals, and a real macOS sandbox with
writable TMPDIR and restricted /tmp.

### 2026-11-20: Handle non-UTF-8 socket paths

Socket selection uses a short UTF-8 path when the configured temporary path
cannot be passed through the daemon CLI and WebSocket URL. Verified CLI and
lifecycle tests on macOS and exercised the exact selection helper with a real
non-UTF-8 directory and Unix socket in Linux. A Linux full-app test is included.

### 2026-11-20: Show Python tool activity in Electron

Show Python source and nested tool calls with their status and errors, including
when a session is restored. Match streamed tool updates by part ID and decode
the daemon's tool-state status field. Verified the UI and client suites and
production build, Electron host tests, and a live Electron session with a nested
read, restored history, and a denied write.

### 2026-11-20: Make Python tool activity easier to skim

TUI and Electron tool cards lead with the nested tools that actually ran and
show syntax-colored Python. Python display indentation uses parsed syntax to
keep multiline strings intact; expanded details retain the original source.
Verified TUI rendering and golden tests, UI tests, and the production build.

### 2026-11-20: Harden Python activity rendering

Show nested names in tool batches, use the active syntax palette, preserve
colors while wrapping, and avoid displaying a guessed Python sensitivity.
Bound parsing and highlighting for large cells. Verified the full TUI suite,
the web UI suite and build, and shared client tests.

### 2026-11-20: Bound Python redraw work

Cache parsed and highlighted Python cells by source, palette and expansion
state, favoring recent cells and showing older overflow as plain source.
Verified TUI rendering, history and golden tests, and benchmarked dirty redraws
with up to 300 large cells.

### 2026-11-20: Run manual compaction immediately

The daemon compacts and persists context when it handles `/compact`, then
reports the result to the TUI. Compaction waits for any active turn and reports
when there is nothing to compact or when it fails. Verified daemon end-to-end,
agent compaction, and TUI dispatch tests.

### 2026-11-20: Preserve flagged context through compaction

Persist flags and unflags per session, retain included context when rebuilding
compacted history, and report recoverable file and sidecar errors without
discarding the prior context. Reset the context meter after compaction and
keep usage through temporary metadata failures. Verified agent, tool, daemon
WebSocket and session-lifetime tests, TUI client flow, and web UI/client tests.

### 2026-11-20: Update context meter snapshots

Refresh window-navigation snapshots for the unknown context meter after
compaction. Verified the full TUI test suite.

### 2026-11-21: Verify and rewrite public documentation

Verified all 38 Markdown pages under `docs/` against the codebase and rewrote
them for direct, concise prose while leaving the homepage lander
(`site/src/pages/index.astro`) untouched.

Fixed factual drift across user and developer guides, including the TUI layout
diagram and bottom status bar in `docs/getting-started/quick-start.md`,
workspace/permission details in `docs/getting-started/configuration.md` and
`docs/using-mew/permissions.md`, Codex model IDs and per-model provider shapes
in `docs/using-mew/providers.md`, extension manifest/consent/token rules in
`docs/using-mew/extensions.md` and `docs/development/dev-extensions.md`, protocol
revision 4 and `SubmitPrompt`/`Prompt` concurrency in
`docs/development/dev-protocol.md`, workspace crate maps and GPUI desktop notes
in `docs/development/dev-architecture.md`, tool sensitivities in
`docs/development/dev-tools.md`, and implemented TUI UX status in
`docs/development/dev-tui-ux.md`.

Verified the site build (`ASTRO_TELEMETRY_DISABLED=1 ./node_modules/.bin/astro build`)
and test suite (`node --test tests/*.test.mjs`, 12/12 passing, 40 pages built
with zero Expressive Code warnings).


### 2026-11-21: Tighten homepage lander copy and remove section numbers

Rewrote the homepage lede and garden room sections in `site/src/pages/index.astro`
with concrete multi-client, subagent, persona, permission, and local-session
behavior while removing the numbered eyebrows and keeping the existing H1.

Updated `site/tests/homepage.test.mjs` and verified `astro build` plus all 12
site tests.

### 2026-11-21: Replace ownership verbs and refine homepage lede

Updated the homepage lede in `site/src/pages/index.astro` and `site/tests/homepage.test.mjs`,
and replaced vague responsibility verbs (`owns`, `handles`, `drives`, `manages`,
`powers`, `governs`, `holds`) across `site/src/pages/index.astro` and `docs/`
with concrete action verbs. Verified `astro build` (40 pages) and all 12 site
tests.


### 2026-11-21: Inset window frame for the web/electron UI

Switched the session rail to the shadcn `inset` sidebar variant and made the
desktop panel group a rounded content card on the sidebar background. Route
headers (conversation, settings) now portal into a frame titlebar row above the
card via `FrameTitlebar`; the conversation title renders as `workspace / title`.
Focus-restore lookups for the workbench and summary triggers now search the
document, since those buttons live in the titlebar. Verified web-ui `tsc` and
all 242 vitest tests; `vite build` was not run (esbuild spawn blocked in the
sandbox).


### 2026-11-21: Clear build warnings and package the electron debug app

Removed unused `mew-provider-router` and `qrcode` workspace dependencies. Shiki
core and engine now load lazily, and React is split into its own chunk, cutting
the web-ui entry chunk from 807 kB to 491 kB; `chunkSizeWarningLimit` is 650 kB
to cover the lazy oniguruma wasm chunk. Packaged the debug Electron app
(requires agent-browser >= 0.34 and the electron binary download). Verified
clean `cargo build --locked -p mew`, clean web-ui build, and 242 vitest tests.


### 2026-11-21: Redesign session rail, draggable sidebar, and titlebar workbench tabs

Redesigned `SessionRail` to match the inset frame aesthetic: moved sidebar
collapse and search to the top chrome row, added a full-width `+ New chat` pill
button, added a section header (`Conversations` / `Projects` / `Groups`) with a
compact `ListFilter` dropdown and `FolderPlus` trigger, and updated `SessionRow`
with relative timestamps (`1m`, `2h`) and single-line rows in workspace mode.
Switched the sidebar to `collapsible="offcanvas"` and added a draggable resize
handle (`200px`–`440px`, persisted in `mew.workspaceSurfaces`) with Apple-style
proximity pill indicators on both split handles. Portaled the desktop workbench
tab strip into the window titlebar via `FrameWorkbenchTitlebar`, tracking the
live workbench split via `ResizeObserver`, and smoothed drag-collapse/expand
transitions on the summary and workbench panes. Verified all 243 vitest tests,
clean `tsc`, and packaged debug Electron build.


### 2026-11-21: Two-stage model and thinking effort picker with search

Replaced `ModelPill`'s single long dropdown with a two-stage popover modeled on
Codex: stage 1 renders a compact effort card with a pill track + step-dot
visualization (`Off` plus the active model's thinking variants), quick off/reset
controls, and a center model button (`Model Name >`) that advances to stage 2;
stage 2 provides an instant search input and scrollable provider-grouped model
list with a back button to return to the effort stage (models without thinking
variants open directly to stage 2). Updated `model-pill.test.tsx` and verified
all 243 vitest tests and packaged debug Electron build.


### 2026-11-21: Add Jianghu website themes, Instrument Sans + Sentient default fonts, and effort card polish

Added `jianghu-dark` and `jianghu-light` themes (matching `jianghu/mew-palette.css`)
to `crates/mew-tui/resources/theme_manifest.json` and `mew-web-ui/src/themes.json`,
and ran `theme_codegen`. Bundled `instrument-sans.woff2` and `sentient.woff2` in
`mew-web-ui/public/fonts/` and made `jianghu` (`Instrument Sans` + `Sentient`)
the default font choice in `mew-web-ui`. Polished the thinking effort slider
track with a recessed inner well, distinct circular thumb cap on the filled
capsule, and refined center pill borders. Verified all 244 vitest tests and
packaged debug Electron build.


### 2026-11-21: Split title and body font pickers and rename Codex theme display names to Argenteus

Split the Appearance font selector into independent **Title font** (`data-title-font`
→ `--font-display`, default `sentient`) and **Body text font** (`data-body-font`
→ `--font-sans`, default `instrument-sans`) pickers in `theme.tsx`, `index.css`,
and `settings.tsx`. Updated the display names for `codex-dark` and `codex-light`
in `mew-web-ui/src/themes.json` to **Argenteus dark** and **Argenteus light**.
Verified all 244 vitest tests and packaged debug Electron build.


### 2026-11-21: Simplify composer left controls and add project/repo selector on new chat screens

Simplified the left side of the composer (`input-area.tsx`, `persona-pill.tsx`,
`status-footer.tsx`): converted the static permission label into an interactive
`PermissionPill` dropdown that renders as a compact shield icon when in default
(`standard`) mode and shows a label only when overridden; updated `PersonaPill`
to render as a compact user icon when on `default` and show a label only when a
custom persona is selected; hid the floating `...` `StatusFooter` button on
empty/idle sessions until tokens, cost, subagents, or multi-client activity
exist. Added `WorkspaceSelectorPill` (`chat-surface.tsx`, `routes/index.tsx`)
under `"What can we work on?"` on empty/new conversation screens with quick
recent-repo chips and a folder browser trigger. Verified all 244 vitest tests
and packaged debug Electron build.


### 2026-11-21: Remove the duplicate thinking-off buttons in the model popover

The effort stage of the model popover had two controls bound to the same
command: a lightning bolt ("Turn thinking off") and a reset arrow ("Reset
effort"). Both called `setVariant("")`; the arrow was only disabled when the
effort was already off, so it read as a second affordance for one action. Both
are gone. "Off" remains reachable as the first step of the effort slider.

The center pill (effort label + model name, opens the model picker) lost its
`bg-accent/55` fill, border, and shadow, so it now sits on the popover
background and only takes `bg-accent` on hover.

Added a test that turns thinking off through the slider's Off step, the only
remaining path now that the two buttons are gone.

Verified `tsc -b` in `mew-web-ui` and all 245 vitest tests.


### 2026-11-21: Derive reasoning levels from models.dev, fix title generation requests

DeepSeek V4.1 Flash 1017 (catalog id `deepseek-flash`, provider `deepseek`)
showed no reasoning levels. models.dev publishes `reasoning_options: [toggle,
effort(low, high, max)]` for it, but the parser discarded that for every
provider outside a hardcoded `opencode`/`opencode-go`/`openrouter` + `hy3`/`hy4`
allowlist, and the built-in fallback keys on `id.contains("deepseek") &&
id.contains("v4")`, which `deepseek-flash` fails because "V4.1" only appears in
the display name. Result: an empty variant list, so the model picker had no
effort stage.

`Model` now carries `effort_levels` (the raw levels a provider publishes) instead
of guessing wire params at parse time. `setup::providers::derive_effort_variants`
encodes them as `thinking_variants` at load, for providers whose shape is
`openai` or `responses` only, since those adapters send `reasoning_effort`
verbatim; levels mew already encodes keep their built-in params (Qwen's
`enable_thinking`, its explicit `off`), and levels only the catalog knows are
added as plain `reasoning_effort`. Anthropic-shaped providers are skipped: they
spell effort as `thinking` + `output_config.effort`.

Title regeneration never produced a generated title: every titled session on
disk held the truncated first user message instead, and the auto-title path
shares the same code. The title and summary calls sent
`reasoning: {"type": "disabled"}`, which no adapter understands: the OpenAI and
Anthropic adapters copy reasoning params into the body verbatim, so it went out
as an unknown top-level `type` field, and only the Responses adapter had a
special case for it. Both calls also capped output at 30/60 tokens with
`temperature: 0.3`; providers count thinking tokens against that cap, so a
reasoning model could spend the whole budget before emitting text and return
nothing (one session stored just `,`). Both now go through `utility_request`,
which leaves reasoning unset, drops the forced temperature, and allows 512
tokens. Title-generation failures log at `warn` instead of `debug` so the
fallback is visible.

Verified `cargo test -p mew-catalog` (56), `cargo test -p mew --bin mew
setup::providers` (65), `cargo test -p mew-daemon` (183 across suites, including
the e2e regenerate-title path), `cargo clippy --all-targets` clean for
`mew-catalog`, `mew-daemon`, and `mew`. Not verified: the fixed title request
against a live provider, and whether DeepSeek accepts `reasoning_effort` at all
three published levels (models.dev is the only source for that).


### 2026-11-21: Add conversation timeline tick scrubber and hover preview card

Added `ConversationMinimap` (`mew-web-ui/src/components/conversation-minimap.tsx`)
and mounted it on the left edge of `VirtualChatSurface` and `ChatSurface`. The
rail pairs user messages with subsequent assistant responses into navigable
turns, renders a vertical tick ruler with proximity wave magnification, tracks
the active visible turn, and reveals a floating preview card with the user
prompt, a 3-line assistant snippet (with inline bold formatting), and a
per-session turn bookmark toggle. Clicking a tick or the preview card scrolls
the transcript to that turn. Added `conversation-minimap.test.tsx` and verified
all 247 vitest tests, clean `tsc`, and packaged debug Electron build.

### 2026-11-21: Fix isolated Xcode Python startup

Allowed the Xcode Python framework's `Python3` library in the isolated worker's macOS sandbox. Added a regression test using `/usr/bin/python3`, which reproduced the dyld sandbox failure before the fix. Verified `cargo test -p mew-agent isolated_python -- --nocapture` (3 tests) and `cargo fmt --all -- --check`.

### 2026-11-21: Verify and commit desktop work

Verified the current desktop changes with 247 web UI tests, the catalog and daemon suites, 65 provider setup tests, homepage tests, theme codegen and architecture checks. The pre-commit hook passed with Zig 0.15.2 and the installed macOS 15.4 SDK. Built and installed the Electron app from this worktree.

### 2026-11-21: Preserve provider request session identity

Provider requests from agent turns now carry their session ID, including distinct
IDs for parallel subagents. Independent classifier and daemon summary requests
remain unscoped so they cannot reuse a conversation's provider state.

Verified the parent/parallel-child regression, all 323 `mew-agent` library tests,
and test compilation for the daemon and existing provider adapters.

### 2026-11-21: Add AGY bridge building blocks

Added a private AGY launch policy, bounded local MCP listener, CLI stream parser,
and structured conversation replay projection. The policy uses a minimal custom
agent and explicit tool grants without blanket permission skipping. These components
do not yet expose an AGY provider or provide an OS isolation boundary.

Verified the crate tests and clippy, a real AGY text stream, a conflicting system
instruction probe, and an official AGY MCP call through the restricted relay.

### 2026-11-21: Add bounded AGY process supervision

Added Unix subprocess supervision with explicit launch specifications, bounded
stderr capture, per-process-group cancellation and workspace ownership through
cleanup. A caller must supply an actual isolation boundary; supervising a host
Docker client does not by itself stop its container workload.

Verified the crate tests and clippy, 20 repeated macOS lifecycle runs, and the
Linux lifecycle suite in a disposable container with an init process. An earlier
macOS EPERM did not recur after group verification was moved before reaping;
the exact original syscall failure was not captured.

### 2026-11-21: Propagate cancellation through provider turns

Provider requests now share their owning turn's cancellation token. Direct and
workspace permission waits stop on cancellation, and a late approval cannot
start the tested write. Independent child turns retain separate tokens.

Verified cancellation and two-subagent behavior, provider adapter and daemon
checks, and targeted clippy with isolated Mew state directories.

### 2026-11-21: Coordinate AGY tool handoffs

Added a session coordinator and provider adapter that forward client-owned MCP
calls through Mew's tool loop. Handoffs check the conversation and tool result,
propagate cancellation, and wait for process and listener cleanup. No concrete
isolation boundary or provider configuration is wired into the application yet.

Verified the complete `mew-agy` crate suite with isolated state, including
mismatched continuations, cancellation, pending approvals and server shutdown.

### 2026-11-21: Preserve safe AGY failure categories

Provider errors retain the session's sanitized quota, authentication and
capacity categories without exposing raw CLI error text. Verified with the
provider subprocess tests, including a secret canary in the CLI error.

### 2026-11-22: Preserve Mew tool names through AGY

AGY-facing aliases now accommodate long or non-ASCII Mew tool names while
restoring the exact Mew name for execution. Alias generation avoids collisions
with real tool names. Verified with provider subprocess and MCP handoff tests.

### 2026-11-22: Add local AGY sandbox building blocks

Added a macOS Seatbelt boundary with a restricted Google CONNECT proxy and
per-session MCP endpoint. AGY retains access to its own normal CLI settings
folder and the separate app-data profile. Other supported platforms fail closed.

Verified sandbox filesystem, process and port canaries, proxy denial and
shutdown, IPv6 port reservation, and a live Google CONNECT. Authenticated AGY
execution remains to be verified.

### 2026-11-22: Verify local AGY startup

The isolated official CLI starts its help command, but an authenticated prompt
fails under the strict local boundary. AGY requires an ephemeral TCP listener;
tested Seatbelt rules that allowed it also accepted connections through a
non-loopback interface. A temporary listener experiment reached an AGY
authentication error even after securityd and trustd lookup allowances.
Those experimental permissions were removed; the local provider remains
fail-closed and the authenticated prompt has not passed.

The local auth probe attempted `play.googleapis.com`; allowing that exact host
made its CONNECT succeed, but AGY still returned an authentication error.
Temporarily permitting loopback connections and securityd/trustd lookups did
not resolve it, and those experimental permissions were removed. Verified the
proxy policy against live Google CONNECTs and reran the isolated CLI suite.

### 2026-11-22: Reuse the existing local AGY identity

The local provider no longer creates or redirects to a Mew-specific AGY profile.
It discovers `agy` on PATH and preserves the existing AGY and XDG identity
settings, with read-only access to the observed Gemini configuration. Verified
with the isolated bridge suite and focused Mew tests. The user's CLI returned
its model list with its normal environment, but a real sandboxed prompt still
fails at the previously documented listener and authentication boundaries.

### 2026-11-22: Add explicit local AGY execution

An explicit `[antigravity] isolated = false` setting uses the existing local
`agy` executable and account without an OS sandbox; isolation remains the
default. Client tools are routed through Mew's MCP server and its permission
engine. AGY is told how to discover those tools through its MCP interface.

Verified a real local-AGY text prompt and client-tool round trip, a full Mew
read task, a permitted temporary write and an explicit deny rule. The AGY
crate and Mew CLI test suites pass with isolated Mew state. `mew run` itself
automatically approves permission requests; explicit deny rules still apply.

A live daemon check verified explicit denial and allow-once approval for AGY
write calls, plus asynchronous discovery of 23 local models. In a two-subagent
run one child completed and the other was reported aborted; its underlying
failure was not retained. The agent currently can mask provider failures as
aborts, which needs correction before interpreting that result.

### 2026-11-22: Preserve AGY errors in child sessions

AGY session failures without an active tool no longer cancel their owning turn
before the provider error is delivered. Active tool cancellation still stops
the owning turn. After the fix, a retained live daemon run started two distinct
AGY-backed Mew subagents, waited for both and received both expected results.
The earlier aborted child's original cause remains unknown.

### 2026-11-21: Fold tool calls into one-line rows in the chat view

Rewrote `ToolCallCard` so a settled tool call is one muted row — `Searched "pattern"`, `Edited CURRENT.md +1 -2`, `Ran <command>` — with no card border and no always-visible output block. Detail (python source, nested calls, output preview) stays open only while a call is running or failed, and folds otherwise; a replayed session must not unfold every row, and those sessions record tool calls without a terminal state. Removed `ToolCallGroup`/`groupParts` from `message-item.tsx`: consecutive calls now render as consecutive rows instead of a "N tool calls" fold that required a second click.

Also fixed tool matching, which compared against names no tool has: `bash` (not `shell`), `edit_str_replace`/`edit_hashline` (not `edit`). The input view is now chosen from the payload shape, so string edits get a diff and hash-anchored patches show the target path taken from the patch header. Paths render relative to the session cwd, and output previews opt out of the `typeset` `pre` box. Pluralized the reasoning step count.

Rendering a real 80-tool-call session through `mew-web` exposed two defects that the fixture hid: rows kept a live-looking elapsed time (`12632659.9s`) because history records a start and no end, and rows showed full absolute paths even with no session cwd. Duration now renders only when the tool reported an end or is still running, and paths outside the workspace keep their last two segments with the full path on the row title. Both have tests.

Verified `pnpm --filter mew-web-ui exec vitest run` (254 tests), `tsc --noEmit`, `pnpm --filter mew-web-ui build`, and screenshots of the real UI served by `mew-web` against a live daemon, collapsed and expanded. Not changed: session files persist tool calls as `pending` (all 94 in that session), so replayed rows keep the pending icon; that belongs to the session writer, not the view.

### 2026-11-21: Fold each turn's work into a "Worked for" line

The transcript now renders turns instead of messages. `lib/turns.ts` groups a prompt with the assistant messages that answered it — the daemon stores one assistant message per provider round, so an answer spans several — and `components/turn-item.tsx` folds everything before the closing text run into one `Worked for 1m 5s` line, leaving the answer visible. Reasoning no longer has its own "Reasoning · N steps" disclosure: it renders as plain dimmed text inside the work log, and `reasoning-block.tsx` is deleted.

Guardrails: a turn that is still running shows `Working for 12s` with its work open and is not a disclosure yet; a turn that ended without an answer stays open; a turn containing a failed tool reports `· 1 failed` on the collapsed line rather than hiding the failure. Durations come from `message.time.completed` for history and from `message_end` for live turns (`ChatMessage.completedAt`, new field).

Both surfaces render turns: `chat-surface` maps `buildTurns(messages)`, and `virtual-chat-surface` virtualizes turns while keeping `data-index` on each turn's first message so the minimap's scroll targeting still resolves.

Verified `pnpm --filter mew-web-ui exec vitest run` (268 tests, including new `turn-item` and `turns` suites), `tsc --noEmit`, `pnpm --filter mew-web-ui build`, plus screenshots of the real UI served by `mew-web` against a live daemon: a replayed session showing `Worked for 25s`, `Worked for 10s`, `Worked for 3m 19s` collapsed, and one expanded into its reasoning, narration, and tool rows. Not verified: a live streaming turn end to end (needs a provider round), and the auto-scroll behaviour when expanding the newest turn at the bottom of the viewport.

### 2026-11-22: Full-bleed transcript, floating composer, context ring

The chat region now scrolls the full width of the conversation panel and all the way down behind the composer. Previously the summary panel was a sibling that shortened the scroller, so the scrollbar stopped at its left edge (measured: scroller right 1235 while the panel ran 1235–1491); now the aside is an overlay and the scroller's right edge is the panel edge (1491), leaving the scrollbar in the 12-point gap right of the summary card. Content does not move: `--summary-inset` keeps the column at the same x (384 at 1500px, 293 at 1000px).

`ConversationLayout` takes the composer as a `footer` prop, measures it with a ResizeObserver, and publishes `--composer-height`. The composer floats at the bottom of the region with a background gradient above it, the transcript's `padding-bottom` clears it, and the aside's bottom stops at its top. This puts messages under the chatbox (as asked) instead of ending the scroller above it.

Replaced the "…" button under the composer with a context-usage ring beside the model name. `StatusFooter` became `ContextIndicator` + `YieldBanner` (`session-status.tsx`): the ring fills with context used and shifts from accent to warning to destructive at 70% and 90%, the tooltip carries `used / window · pct`, and clicking it opens the session details (connection, tokens, cost, attached clients, yield, daemon version) that previously hid behind the dots.

Verified `tsc --noEmit`, `pnpm --filter mew-web-ui exec vitest run` (272 tests, new `context-indicator` suite), `pnpm --filter mew-web-ui build`, and Playwright screenshots of the real UI at 1500px and 1000px plus a zoomed ring check at 21/78/97/unknown. Not verified: Electron's own window and classic (non-overlay) scrollbars on Windows/Linux, where the bar takes layout width.

### 2026-11-22: Todos in the overview, follow-scroll, and a jump-to-latest control

`TodoPanel` was exported but imported nowhere, so the agent's plan never reached the UI. Its content now lives as a Todos section in the conversation overview beside Changes, with a `done/total` count, per-status icons (no emoji), two-line clamped rows, and a `+N more` cap. `todo-panel.tsx` is deleted rather than left as a second renderer.

Follow-scrolling was not working: the surface set `anchorTo`/`followOnAppend`, which only react to appended rows, while streaming grows an existing row. `lib/use-follow-scroll.ts` now owns it — it tracks the distance from the bottom, re-pins after each content change only while the reader is already there, re-pins once more on the next frame so late measurement cannot win, and pins instantly on session switch. Both surfaces use it, replacing `ChatSurface`'s private `autoScroll` ref.

Scrolled away from the bottom, `ScrollToLatest` floats above the composer: a circular chevron whose motion lives on the arrow rather than the button (an animated button box is unclickable for both Playwright and careful humans — that is how the first version failed).

Verified `tsc --noEmit`, 275 vitest tests (three new overview-todos cases), `pnpm --filter mew-web-ui build`, plus browser probes: in a real layout, appending while pinned keeps distance 0 and appending while scrolled away leaves the reader where they were (660 → 744 with no scroll), and in the app the control appears at distance 106 and returns to distance 0 when clicked. Screenshots confirm the overview Todos section and the control sitting clear of the composer's fade.

### 2026-11-22: History loading without losing the reader's place

Loading an older page used to sit in a fixed strip above the transcript (stealing its height) and then yank the view, because prepending rows looked like new content to the follow logic. Three fixes:

`useFollowScroll` gained `holdPosition()`: before requesting history it records the top visible row and its viewport offset, and after the prepend it shifts `scrollTop` by exactly that row's movement. Verified in a real layout — prepending six rows grew content by 504px, `scrollTop` moved 504px, the anchor row moved 0px. Anchoring keys on `data-turn-key` (the turn's first message id), not an index, because prepends shift every index.

The strip is gone: `LoadEarlier` floats over the transcript like the jump control, showing "Load earlier messages" near the top and a skeleton card (three pulsing bars, `aria-live`) while the page is in flight. Reaching the top also auto-loads, but only when the list is actually scrollable, so a short transcript cannot chain-load the whole session.

Found while measuring the composer: the virtualized row wrapper carried `data-index={turn.messageIndex}`, but `virtualizer.measureElement` reads `data-index` to attribute row heights — message indices are not item indices, so heights were recorded against the wrong rows and the list's total height drifted (~260px of phantom space at the end). Rows now carry `data-index` (item), `data-message-index` (minimap navigation) and `data-turn-key` (scroll anchoring).

Also: `--composer-height` now feeds the follow dependencies through a `ComposerHeightContext`, and clearance is `3rem`. Measured before the fix — growing the composer to five lines left the transcript 120px away from its new bottom, with the newest lines behind the box; after, `scrollTop` tracks it and the last row ends 52px above the composer.

Verified: 277 vitest tests (new `load-earlier` suite), `tsc --noEmit`, UI build, and browser probes for the bottom clearance (content ends at 733px, padding starts there, composer at 785), composer growth, and the prepend hold. Not verified: Electron's own window, and the prepend hold during an actively streaming turn.

### 2026-11-22: Keep pulling history until a page is worth looking at

A page of history is 24 messages, and most of them are tool results, which render nothing — one page often added zero visible pixels, so a session opened with the same tiny tail and "nothing loaded". Two rules now:

- opening a session fills the viewport: while the transcript is shorter than the window and history remains, another page is requested.
- a page that adds less than 480px of visible material triggers another request, so one gesture or one open keeps going until something shows up. Measured: cursor 125 → 29 and height 2426 → 14639 from a single scroll gesture, and the row at the top of the viewport is identical before and after.

The in-flight flag is cleared by an effect that runs after the decision effect, so the follow-on request waits for `loadingCursor` to clear instead of reading it stale — that was why only one page ever arrived.

Prepend compensation also moved from a per-row anchor to a scroll-height delta. The row anchor failed once the anchor was virtualized out of the DOM, leaving the reader at the top and re-triggering the load; height delta needs no mounted rows. Proven in a controlled page first: prepending six rows grew content by 504px, `scrollTop` moved 504px, anchor moved 0px.

Verified: 277 vitest tests, `tsc --noEmit`, UI build, and app probes for page accumulation and the top-of-viewport anchor. Not verified: the pixel-exact anchor during a prepend inside the app (the honest check was confounded by one 8000px turn spanning the viewport) — that rests on the controlled-page proof.

### 2026-11-22: Composer clearance survives session switches and growth

The transcript's bottom clearance came from a `ResizeObserver` created in a mount effect. The composer subtree remounts on a session switch, which left that observer watching a detached node, so `--composer-height` froze at whatever the first session measured and later composer growth could not move the padding. It is now a callback ref that re-observes whenever the node changes.

Measurement also switched from `contentRect.height` to `borderBoxSize.blockSize`: the footer's own padding is occupied space, and skipping it left the clearance 8px short. Clearance is now a constant 60px measured across four states — fresh load, after history load, after a session switch, and with the composer grown to four extra lines (`--composer-height` 118 → 194, padding 166 → 242).

Verified: `tsc --noEmit`, 277 vitest tests, UI build, and app probes for those four states. Not reproduced: the reported "clearance only on first load" on the user's own screen — every state I can drive here clears correctly, so the remaining report needs the exact action that loses it.

### 2026-11-22: Overview todos show open work first, then the newest finished

A session accumulates every plan it ever wrote, so the overview listed the first four items forever — old finished work burying what was still running. `lib/todo-view.ts` now ranks rows: open items in plan order first, then finished ones newest-first, capped at five, with `+N earlier` for the rest and an `N open · M done` header instead of a bare `done/total`.

Not changed: the todo list itself still grows for the life of a session, because clearing it is the agent's call (`todo_delete`), not the view's. A "clear finished" control would need a daemon action.

Verified: 282 tests (new `todo-view` suite covering ordering, the cap, and that open work is never dropped for finished work), `tsc --noEmit`, UI build, and a screenshot of the panel on a session whose plan is fully complete.

### 2026-11-22: Python cells stay folded, and thinking traces close themselves

A Python cell used to open itself while running and fold when it finished, because the collapsed row said only "Python" until the nested call events arrived. The row now reads the source: `lib/python-calls.ts` extracts `tools.<name>(...)` and its first path-like argument (skipping matches inside string literals, so a message that mentions `tools.read()` is not a call), giving `Python grep desktop-electron, read AGENTS.md` before anything runs. With that, the cell never auto-opens — it is a script, not a live log, so it stays folded in every state; other tools still show their output while running or on failure.

Finished thinking traces now disappear on their own. While a turn runs, the work log renders only reasoning that is still arriving; the rest is dropped from view and comes back when the line is opened by hand. When the turn settles, the whole work log folds into `Worked for …` as before.

Not added: the toggle for that behaviour. There is no general preferences surface in the web UI (only theme prefs), so a real option would need one first — say the word and it is a small store plus a switch in Settings.

Verified: 290 tests (new `python-calls` suite, plus a folded-cell case and a hidden-trace case), `tsc --noEmit`, UI build.









### 2026-11-22: Add Electron install recipe

Added `just desktop-electron-install` to build and install the Electron bundle at `/Applications/mew.app`, with a running-app guard and staged replacement. Verified recipe discovery, the dry run, and replacement and running-app behavior using temporary bundles.

### 2026-11-22: Scope live work to its turn

Kept completed turns collapsed while another turn runs a tool. Verified the new regression test, the turn tests, all 278 web UI tests, and TypeScript. The screenshot's overlapping transcript remains unconfirmed in the running installed build.

### 2026-11-22: Preserve upward transcript scrolling

Stopped following the latest message as soon as the reader wheels upward, and preserve scrolling made while an older page loads. Verified both regressions, the related turn and load-earlier tests, and TypeScript. The updated behavior has not yet been verified in a rebuilt Electron app.

### 2026-11-22: The composer shares the chat column's gutters

The transcript column and the composer were centred in different boxes. The transcript sat inside the chat region minus a `--summary-inset` right padding, while the composer spanned the full region, so with the summary pinned the chat ran up to 128px left of the box you type into. Both now take their horizontal gutters from one class, `.mew-conversation-gutters`, which keeps their centre line identical; the composer's own `px-4 sm:px-6` moved into that class.

The inset itself is now conditional. It only buys anything while the pinned summary panel would overlap the column, so it is set only below `SUMMARY_INTRUDES_WIDTH` (46rem column + 2 × (16rem panel + 24px gap) = 1296px of chat region); on a wider pane the chat stays centred instead of being pushed off centre by a panel that is not in its way.

Verified in Chromium through the bridge with a fake-provider daemon: at region widths 1534, 1234, 1134, 1034, 934, 834, and 734 the transcript and composer columns shared a centre exactly, the inset was `0px` above the threshold and `16rem` below it, and the column kept at least 71px clear of the panel. 292 web UI tests, new inset and gutter assertions included, plus `tsc --noEmit` and the UI build.

### 2026-11-22: Keep selected provider for shared catalog models

When the selected provider offers a model, model resolution now retains it instead of adopting another provider from the catalog's deduplicated entry. Verified 66 provider tests and reproduced new-session creation with the local configuration in an isolated daemon: the old binary failed on the missing OpenCode Zen credential, while the rebuilt binary created an OpenCode Go session.

### 2026-11-22: Verify and install current Electron work

Updated session-store test fixtures for the new turn-index request and verified `just test-js` plus the daemon, protocol and session Rust suites with temporary state. Built and installed the Electron release bundle, verified its signature and packaged binary, and confirmed the restarted daemon answered a protocol ping. The scrolling and transcript appearance still need a live visual check.

### 2026-11-22: Add collapsed thinking previews

Thinking traces now have a collapsed disclosure with their first nonempty line, and remain accessible after thinking ends while a turn is still running. Verified the turn and message tests, including streaming-to-finished expansion, and TypeScript.

### 2026-11-22: Session titles, not summaries, fill the title slot

Persisted titles never reached clients. `ListSessions` carried `summary` and `first_message` but not `custom_title`, and titles otherwise only arrived as `SessionTitleChanged` broadcasts, so a restarted or newly opened frontend showed the AI summary (or the first prompt) wherever the title belongs until something renamed the session. `SessionInfo` now carries `title`, the daemon fills it from the persisted `custom_title`, and every frontend seeds its title map from the list snapshot.

The title chain also stopped treating the summary as a title: the TUI terminal title, TUI sidebar and session pickers, the native desktop conversation list, the web rail, header and command palette, and the mobile session list now resolve title, then first prompt, never the summary. The summary keeps its own slot as a secondary line.

Verified `mew-protocol`, `mew-client-core`, `mew-ui-model`, `mew-daemon --lib`, `mew-mobile-core` and the full `mew-tui` suite (golden frames regenerated: the status footer now shows the persisted title), 296 web UI tests, the web-client node tests, `tsc --noEmit`, the rebuilt `mew-web-client/dist`, and clippy on the touched crates with the tree's existing `nonminimal_bool` lints allowed. `cargo fmt --check` still flags pre-existing hunks in `mew-daemon/src/request_tests.rs`; `cargo check -p mew-desktop` cannot run here because the pinned gpui needs a toolchain where `std::hint::cold_path` is stable.

### 2026-11-22: Animate thinking disclosures

Animated the thinking trace opening and closing using the existing motion timing and reduced-motion rules. The collapsed preview now disappears while the full trace is open. Verified the turn and message tests and TypeScript.

### 2026-11-22: Full access bypasses the workspace-access prompt

`Agent::ensure_workspace_path` asks for approval before a path-based tool touches a path outside `workspace.roots`, and it read no permission mode at all — so "Full access" (Dangerous) still popped the workspace-access prompt in every client, while the permission engine's own tiers (deny rules, bash decomposition, workspace-escape for shell paths) all short-circuit in that mode. It now returns early when the mode is Dangerous. Permissive and Auto still ask: like the secret-file guard, this tier warns about paths the user did not authorize rather than gating the tool itself. Subagent children share the parent's engine, so they inherit the bypass.

Verified `cargo test -p mew --bin mew workspace`: the new `dangerous_mode_bypasses_the_workspace_access_prompt` asks once and fails without the fix, passes with it, and the four existing workspace cases (including the Standard-mode counterpart that must still prompt) pass.

### 2026-11-22: Remove nested markdown code block spacing

Render markdown fences through the preformatted-block handler so Shiki's pre is the only pre element. Excluded the code frame from prose typography and removed the inner Shiki margin, padding, and background. Verified highlighted and streaming fences, all 298 web UI tests, TypeScript, and browser layout for a Rust example.

## 2026-11-21

- Improved the Electron workspace file and changes views with Pierre's code and tree components and more compact controls. Open files persist across conversations and restarts, and selecting a changed file opens it in Files.
- Scoped workspace replies to their sessions, added actionable preview and status errors, and restored workspace watching after reconnects. Verified with Electron, React and client tests, daemon integration tests, and protocol tests.

## 2026-11-21

- Documented the patched Homebrew Zig toolchain for Ghostty builds with Xcode 26.4 and later. Verified the Ghostty build and full workspace clippy with a fresh Zig cache.

## 2026-11-21

- Fixed workspace status scoping, rename and conflict parsing, Review loading and error states, and retryable directory failures. Preserve simultaneous directory replies and coalesce filesystem refresh bursts. Verified with Electron, UI/client tests, daemon and protocol tests, and workspace clippy.
- Sustained workspace changes still cause repeated full untracked-file scans; the UI avoids rebuilding an unchanged tree but the watcher and Git scan remain a scaling concern.

## 2026-11-21

- Added a dedicated Changes workspace with a file tree and selected-file diff, including staged and unstaged changes. Files remains a separate browser. Selected diffs use scoped snapshots and bounded Git commands. Verified in Electron, UI and client tests, daemon and protocol tests, diff tests, and workspace clippy. The workspace watcher scaling concern above remains open.

### 2026-11-22: Integrate Pierre workspace views

Integrated the Pierre file tree, file viewer and changes workspace with the current uncommitted desktop and markdown work. Verified 339 web UI tests, the web client and Electron unit suites, production UI build, and the daemon, protocol and diff Rust suites with isolated state. The production bundle reports larger chunks from Pierre.

### 2026-11-22: Tighten chat code blocks

Reduced code-block margins, removed the separate header band, and tightened code padding and type size. Verified the markdown, code-block and highlighting tests, TypeScript, and a browser rendering of the reported Rust example.

### 2026-11-22: Compact notification sidebar rows

Moved the workspace name beside the title in the notifications view, removed the visible age and folder icon there, and allowed summaries to wrap to two lines while retaining status and attention. Verified the sidebar and attention tests, TypeScript, and a browser rendering of the notification row.

### 2026-11-22: Electron browser tabs attach again

Every browser tab in the Electron app opened a blank white pane. The IPC host returned a partition, the UI mounted a `<webview>`, and no guest process was ever created, so nothing reported an error.

`will-attach-webview` rejected the attachment because `browser.cjs` compared the guest's `params.src` against the permit's raw `initialUrl`. `<webview src>` is a reflected URL attribute, so Electron serializes it before the event: a tab for `https://google.com` arrives as `https://google.com/` and never matched. Pages now store the serialized form through a new `canonicalUrl` in `policy.cjs`, which also keeps the bind-time reload check from firing on every attach.

Verified with a new real-guest case in `tests/browser-renderer.js` (a URL whose only path is `/`) that failed with "Browser guest did not attach." before the change and passes after, the new `canonicalUrl` unit test, and all 32 Electron app unit tests plus the real-Electron security suite. The installed app still needs `just desktop-electron-install` to pick this up.

### 2026-11-22: Keep notification project names visible

Gave the project name space before truncating the chat title, and allowed unusually long project names to wrap. Verified the sidebar tests, TypeScript, and browser layout for both a short project name beside a long title and a long project name.

### 2026-11-22: Fade notification text and reveal row actions

Replaced notification title and summary ellipses with trailing fades, and hide the project label while the row actions are shown on hover or focus. Verified sidebar and attention tests, TypeScript, and browser checks for truncation, project width, and hover visibility.

### 2026-11-22: Sync automation settings

Persisted auto-title and auto-summary in the daemon, synchronized connected clients, and migrated existing browser preferences when no daemon preference exists. Verified daemon restart and migration tests, protocol and mobile automation tests, web client tests, settings UI tests, and TypeScript.

### 2026-11-22: Separate light/dark themes and add 16 built-in themes

Added explicit `mode` metadata to `mew-web-ui/src/themes.json` and `ThemeDef`, exposed `lightTheme`/`darkTheme` and `setLightTheme`/`setDarkTheme` on `ThemeContextValue`, and filtered the Appearance theme picker in `settings.tsx` by `themeMode` (Light only in `light`, Dark only in `dark`, separate Light and Dark sections in `system` without switching out of `system` on selection). Added 16 themes (8 light, 8 dark: Gruvbox Light, GitHub Light, Solarized Light/Dark, Nord Snow, Everforest Light/Dark, Alabaster, Paperback, Sakura, Vespers, Kanagawa, One Dark, Monokai Pro, Night Owl, Oxocarbon) to `theme_manifest.json` and `themes.json`, regenerated `generated-themes.css`, `theme_generated.rs`, and `theme.tmTheme`, and added `theme-codegen` to `justfile`'s `desktop-electron-dev`/`desktop-electron-build`. Verified with `theme_codegen --check`, `mew-tui` `theme::tests` (22 passed), `vitest` `theme.test.tsx` (2 passed), `tsc --noEmit`, and `vite build`.

### 2026-11-22: Superseded navigations stay out of the browser error banner

With the attach bug fixed, opening a tab still showed a red `(-3) loading 'https://www.google.com/'` banner over a page that had loaded correctly. `BrowserHost.bind()` emitted every `loadURL` rejection as a `browser-error` host event; the UI passed that event straight to `setBrowserError`. Electron rejects the in-flight webview navigation as `ERR_ABORTED` when bind loads the requested URL, so the banner described a navigation Chromium had already replaced.

Both loadURL rejection paths now share an `isAbort` predicate that ignores `ERR_ABORTED`/`errno -3` while leaving real navigation failures visible. Verified with a unit test for both error shapes, the new real-guest attach case, and the Electron security suite. The installed Electron app needs one more reinstall before the banner change is live.
### 2026-11-22: Update agent-browser Chrome and pin Electron 45.4.1

`agent-browser install` replaced the local Chrome for Testing 151 with 158.0.8127.36, and `agent-browser doctor` now passes. That browser is separate from the Chromium embedded in the Electron shell, which is what the browser tool attaches to over CDP.

Pinned `apps/mew-electron` to Electron 45.4.1 in `package.json`, the packaging guard and its tests; `pnpm install` updated only the Electron lock entries. pnpm did not download the runtime, so `electron/install.js` was run directly. Electron 45.4.1 ships Chromium 156.0.8078.100, which includes Chromium patches but is still below stable Chrome 158, so agent-browser's CVE warning remains and the pinned-input Electron test still fails on that warning. No stable Electron release ships Chrome 158.

Verified 32 Electron unit tests (one pre-existing packaging skip), the real-guest security suite on the new runtime, and a successful `just desktop-electron-build` producing `target/release/bundle/macos/mew-electron.app`. The installed app has not been replaced.
### 2026-11-22: Render attached images instead of base64 text

Session history turned every `file` part into a text part formatted as `[file: ${url}]`, so an attached screenshot appeared as tens of thousands of base64 characters in the transcript. The web store now keeps file parts structured, and `PartList` renders raster data URLs as bounded inline images. SVG, remote URLs and other files get a compact name/mime chip, so no attachment URL is dumped as prose.

Verified with three new tests (inline image, labelled non-image, history mapping), all 347 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Switch chat markdown to Pierre Words

`MarkdownBody` now uses `@pierre/words/react` instead of `react-markdown` and `remark-gfm`, with the `@pierre/words/highlights` plugin backed by Pierre Light/Dark themes combined through CSS `light-dark()`. Words owns fenced code blocks in chat; copy is enabled, download and line numbers are off. Tool results and file views still use the existing shiki `CodeBlock`, and the TUI renderer is unchanged.

`isAnimating` follows the existing `highlight` flag so streaming text still gets incomplete-markdown repair. Verified with updated markdown tests, all 347 web UI tests, `tsc --noEmit`, a Vite preview screenshot of prose, highlighting, and copy controls, and a rebuilt release Electron bundle. The installed app has not been replaced.

### 2026-11-22: Collapse running tool cards and add optional tool description

Added an optional `description` string property to `Bash::schema`, `WebFetch::schema`, and `PythonTool::schema` without making it required. Updated `ToolCallCard` in `mew-web-ui` so running tool calls remain collapsed by default (keeping failed non-python calls expanded) and display `input.description` (or `input.reason` fallback) as the collapsed row summary when present while preserving the underlying detail in `title` and expanded input. Verified with `cargo test -p mew-tools --locked` (134 passed, 1 ignored; 8 integration tests passed), `cargo test -p mew-agent --locked python_schema_includes_optional_description` (1 passed), `vitest run src/__tests__/tool-call-card.test.tsx` (19 passed), and `tsc --noEmit`.

### 2026-11-22: Add StoryLite component workbench in mew-web-ui

Added `@storylite/storylite` and `@storylite/renderer-react` (`1.6.1`) to `mew-web-ui` with `.storylite/config.ts`, `"stories"` / `"stories:build"` scripts in `package.json`, and starter stories for `ToolCallCard` and `TurnItem`. Verified `pnpm --filter mew-web-ui run stories:build`, `tsc --noEmit`, and `vitest run src/__tests__/tool-call-card.test.tsx src/__tests__/turn-item.test.tsx` (27 passed).

### 2026-11-22: Add StoryLite stories for core chat and layout components

Added StoryLite stories for `MarkdownBody`, `CodeBlock`, `AskUserForm`, `PermissionToast`, `GoalCard`, and `ConnectionBanner` in `mew-web-ui/src/components/*.stories.tsx`. Verified `pnpm --filter mew-web-ui run stories:build` and `pnpm --filter mew-web-ui exec tsc --noEmit`.

### 2026-11-22: Expand StoryLite coverage across chat transcript and session controls

Added StoryLite stories for `MessageItem`, `LoadEarlier`, `JumpToLatest`, `CopyButton`, `ContextIndicator`, and `ConversationSummary` in `mew-web-ui/src/components/*.stories.tsx`. Verified `pnpm --filter mew-web-ui run stories:build` and `pnpm --filter mew-web-ui exec tsc --noEmit`.

### 2026-11-22: Add Pixel Cat Lottie mascot for live turn activity and StoryLite

Extracted the `dark-ink` and `light-ink` Lottie JSON clips and `neutral.png` assets from the Pixel Cat Harness Statuses and Playful Idles packs into `mew-web-ui/public/mascot/{status,idle}/`. Added `lottie-web`, `Mascot`, and `mascotStateForActivity` in `mew-web-ui/src/components/mascot.tsx` (with ink switching, `prefers-reduced-motion` neutral fallback, and lazy dynamic import so jsdom tests stay clean), wired `Mascot` into `TurnItem`'s live working indicator, and added StoryLite stories (`HarnessStatuses`, `PlayfulIdles`, `Neutral`) plus unit tests in `mew-web-ui/src/__tests__/mascot.test.tsx`. Verified `vitest run src/__tests__/mascot.test.tsx src/__tests__/turn-item.test.tsx` (12 passed), `pnpm --filter mew-web-ui run stories:build`, and `pnpm --filter mew-web-ui exec tsc --noEmit`.

### 2026-11-22: Keep latest TurnItem working between multi-round tool calls

`message_end` sets `completedAt` on each assistant round, so between a finished tool call and the next provider round `TurnItem` briefly treated the turn as completed (`Worked for ...`). Passed `isLast` from `ChatSurface` and `VirtualChatSurface`, kept `TurnItem` in `live` state while `confirmedSessionId` is `running` in `availableSessions`, and kept `endedAt` advancing with `now` while live. Verified with a new regression test in `mew-web-ui/src/__tests__/turn-item.test.tsx` (9 passed) and `tsc --noEmit`.

### 2026-11-22: Make ToolCallCard manually expanded only

Removed `showLiveDetail` auto-expansion on failed tool calls in `ToolCallCard` (`mew-web-ui/src/components/tool-call-card.tsx`), so all tool cards stay collapsed by default until opened by the user. Updated `mew-web-ui/src/__tests__/tool-call-card.test.tsx` (19 passed) and verified `tsc --noEmit`.

### 2026-11-22: Collapse step runs in live TurnItem while keeping intermediate prose visible

Added `groupWorkSegments` in `mew-web-ui/src/lib/turns.ts` and `WorkStepGroup` in `mew-web-ui/src/components/turn-item.tsx` so live turns keep intermediate prose visible inline while folding consecutive thoughts and tool calls into collapsed-by-default step-group disclosures (`N thoughts · N tool calls`), and collapse everything into `"Worked for ..."` once the turn finishes with a final answer. Added `DemoLiveStreaming` and `DemoFinalSettled` stories in `mew-web-ui/src/components/turn-item.stories.tsx`. Verified `vitest run src/__tests__/turn-item.test.tsx src/__tests__/turns.test.ts` (19 passed), `pnpm --filter mew-web-ui run stories:build`, and `tsc --noEmit`.

### 2026-11-22: Show active step on live Working header and hide standalone thought groups

Updated `TurnItem` (`mew-web-ui/src/components/turn-item.tsx`) to display the running tool's `description` (or fallback label / `"Thinking"`) inline on the `"Working for ..."` header and hide standalone thought-only `WorkStepGroup` rows when multiple live segments exist. Updated `mew-web-ui/src/__tests__/turn-item.test.tsx` (10 passed) and verified `tsc --noEmit` and `stories:build`.

### 2026-11-22: Remove interpuncts from TurnItem and WorkStepGroup

Replaced `·` separators in `TurnItem` and `WorkStepGroup` (`mew-web-ui/src/components/turn-item.tsx`) with `, ` between thought/tool counts and spacing (`gap-2`) around active step and failure labels. Updated `mew-web-ui/src/__tests__/turn-item.test.tsx` (10 passed) and verified `tsc --noEmit`.

### 2026-11-22: Add status alternate Lottie clips and alternating playback

Extracted the 8 `-alt` harness status Lottie JSONs (`thinking-alt`, `busy-alt`, `waiting-alt`, `retrying-alt`, `starting-alt`, `working-alt`, `searching-alt`, `queued-alt`) for `dark-ink` and `light-ink` into `mew-web-ui/public/mascot/status/`. Updated `Mascot` (`mew-web-ui/src/components/mascot.tsx`) to alternate between base and `-alt` clips on `complete` when `loop` and `alternate` are enabled, and added `StatusAlternates` in `mew-web-ui/src/components/mascot.stories.tsx`. Verified `vitest run src/__tests__/mascot.test.tsx` (4 passed), `tsc --noEmit`, and `stories:build`.

### 2026-11-22: Move live TurnItem status row to bottom with entrance/exit transitions

Added `.motion-presence` grid-row height + opacity/translate transitions in `mew-web-ui/src/index.css` (with `@starting-style` entrance and `prefers-reduced-motion` support) and `usePresence` in `mew-web-ui/src/components/turn-item.tsx`. Moved the live `[Mascot size={32}] Working for ...` row to the bottom of `TurnItem` while keeping the settled `"Worked for ..."` disclosure at the top, animating both rows' entrance and exit. Verified `vitest run src/__tests__/turn-item.test.tsx` (10 passed), `tsc --noEmit`, and `stories:build`.

### 2026-11-23: Store and serve attachments via daemon blob store and wire protocol

Added `BlobStore` (`crates/mew-session/src/blobs.rs`) storing content-addressed attachments under `<session_dir>/blobs/<sha256>` with `mew-blob://` URL helpers and a 10 MB cap. Added `upload_attachment` / `get_attachment` wire commands in `crates/mew-protocol/src/lib.rs`, daemon handlers and `data:`-URL ingestion in `crates/mew-daemon/src/lib.rs`, outbound provider blob resolution in `crates/mew-agent/src/turn.rs`, and `uploadAttachment` / `getAttachment` on `MewClient` (`mew-web-client/src/index.ts`). Updated `FilePartView` in `mew-web-ui/src/components/message-item.tsx` to fetch `mew-blob://` attachments on demand into cached object URLs with lazy raster thumbnails, a lightbox preview dialog, and non-image downloads (leaving `mew-mobile-core` / iOS UI wiring stubbed). Verified `cargo test -p mew-session -p mew-protocol --locked`, `cargo check -p mew-daemon -p mew-agent -p mew-mobile-core --locked`, `@mew/web-client` build + `tsc --noEmit`, `vitest run src/__tests__/message-item.test.tsx` (12 passed), and `mew-web-ui` `tsc --noEmit`.

### 2026-11-23: Store generated plans in default data_dir/plans/<words>/<plan_name>.md

Updated `WritePlan::generated_in` and `EditPlan::generated_in` (`crates/mew-tools/src/tools/{write_plan,edit_plan}.rs`) so generated plans create a `<word>-<word>` subdirectory and write `<plan_name>.md` inside it (from optional `name` param, first `# ` heading, or `plan.md`), with `EditPlan` validating the two-component `<word>-<word>/<name>.md` path and rejecting symlinks. Wired `mew_config::data_dir().join("plans")` in `crates/mew/src/setup/agent.rs` when `plan_path` is the default, and included that `plans` directory in `agent.workspace_roots` (and `PermissionEngine`'s roots when `workspace.roots` is non-empty). Verified with `cargo test -p mew-tools --locked write_plan` (6 passed), `edit_plan` (7 passed), `cargo check -p mew --locked`, and `cargo test -p mew --locked setup::`.

### 2026-11-23: Scope session plans and workspace root to data_dir/plans/<word>-<word>

Added `session_plan_dir` in `crates/mew-tools/src/tools/write_plan.rs` to pick one `<word>-<word>` directory per session under `<data_dir>/plans/`, deduplicating repeated filenames inside it (`-2.md`, `-3.md`, ...) and tightening `EditPlan` to direct `.md` children of that folder. Wired `crates/mew/src/setup/agent.rs` (`build_tools_with_plans_dir`, `build_permission_engine_with_extra_roots`) and `crates/mew/src/setup/agent_cwd_tests.rs` so each session adds only its own `.../plans/<word>-<word>` folder (not the shared `plans/` root) to `agent.workspace_roots` and `PermissionEngine`. Verified `cargo test -p mew-tools --locked write_plan` (6 passed) and `edit_plan` (7 passed); compiling `mew` remains blocked by the unrelated WIP `AcceptedEnriched` change in `crates/mew-agent/src/agent.rs`.
### 2026-11-22: Clickable file chips in chat prose

File-looking inline code in assistant messages (`` `package.json` ``, `` `src/mascot.tsx` ``) is rewritten outside fenced code into Words' inline `file` island and rendered as a compact chip with an extension-colored icon. Clicking it dispatches `mew:open-file`; `RightRail` reuses its existing `openChangedFile` handler to add or select the Files workbench tab, ignoring events from other sessions. Ordinary inline code and code fences are untouched.

Verified with the new `file-refs` transform tests, a chip click/event test, a right-rail event test (including session filtering), all 358 web UI tests, `tsc --noEmit`, a browser screenshot of the icons, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Align file chips with surrounding prose

File chips inherited their baseline from the leading svg, so their labels sat about three pixels above adjacent inline code and made the line look uneven. `vertical-align: text-top` on the chip aligns its text centre with inline code; measured in Chromium before and after, and confirmed with a magnified screenshot. All 358 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle pass. The installed app has not been replaced.
### 2026-11-22: Refine file chips further

The `text-top` alignment from the previous entry overshot by about 4px against surrounding prose, and the chip background and monospace label made file references look heavier than the rest of the message. Chips now inherit the prose font and size, have no background until hover or focus, and use `vertical-align: -2px`. Measured in Chromium against a plain-text neighbour after the font change: -0.4px versus prose centre, with the hover background confirmed once the theme token was present.

All 358 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle pass. The installed app has not been replaced.
### 2026-11-22: Only real files become clickable chips

Checked the click path in Chromium and in the right-rail test: a chip click dispatches `mew:open-file` and the rail opens or selects a Files tab. The missing piece was validation. Any backticked path became a chip, so invented paths opened dead tabs. `fileExists` now asks the daemon for a one-byte preview per session/path, caches the result, and resolves false on preview errors, missing client, or a five-second timeout. `FileRef` renders ordinary inline code until the probe succeeds; only then does the chip mount.

Verified with an updated markdown test covering both a successful and a failed preview, all 358 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Reveal the workbench and guide file references

A chip click opened or selected the Files tab but left a collapsed workbench collapsed. The `mew:open-file` handler now calls `onOpenChange(true)` before adding the tab, using a ref so the listener stays stable across renders. The right-rail test now starts closed and asserts both actions.

Added `system_prompts/_file_reference_guidance` to the base prompt: inline code that names an existing file becomes a clickable chip, so only confirmed paths should use that form and hypothetical filenames should be plain text. Updated the exact transclusion list assertion in `mew-prompts`. Verified 64 prompt tests, 358 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Emit file references as explicit directives

Following Codex's model-emitted file citations, the web client no longer guesses chips from backticked inline code. The system prompt now asks the model to emit `:file[label]{path="relative/path"}` only for paths confirmed this session, and Words' existing inline island renders those directives. The backtick heuristic and its helper are removed. The one-byte preview check still gates whether a directive becomes a clickable chip.

The TUI cannot render Words islands, so `mew-ui-model` replaces file directives with their label in native transcripts. Verified with a new `mew-ui-model` test, 64 prompt tests, 14 UI-model tests, 356 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Accept absolute paths in file directives

A live file chip using `/Users/natalie/code/mew/PLAN.md` stayed plain text. CDP confirmed the Words island parsed correctly and the daemon replied `absolute paths not allowed`; the same file preview succeeds with `PLAN.md`. `workspacePath` now strips the session cwd prefix from absolute paths before the preview probe and before opening the file, and the prompt requires paths relative to the session working directory. Verified with normalization tests, an integration test that probes an absolute path as relative, 359 web UI tests, `tsc --noEmit`, 64 prompt tests, and a rebuilt release bundle. The installed app has not been replaced.
### 2026-11-22: Allow absolute workspace paths in file tools

The daemon's file service rejected every absolute path before its containment check, so a file directive using `/Users/natalie/code/mew/PLAN.md` stayed plain text even though the path was inside the session cwd. `resolve_scoped` now treats absolute paths like any other target: canonicalize it, then require it to stay under the canonical cwd. Paths outside the workspace still fail, including symlinks that resolve outside it. The client-side cwd rewrite is removed, and the prompt now says both relative and absolute in-workspace paths are accepted.

Verified with a new daemon boundary test, all 129 daemon lib tests, 357 web UI tests, 64 prompt tests, `tsc --noEmit`, and a rebuilt release bundle. The installed app has not been replaced.
### 2026-11-22: Hide empty summary sections

The summary popover always showed Todos, Subagents, Background processes and Sources, including placeholder text like "No todos" and "No background processes". Each is now an aria-labelled region rendered only when it has content; Changes and the workspace name remain. Two workspace-frame tests that used the empty placeholder rows as navigation now seed the relevant activity instead. Verified 358 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Hover label for the summary trigger

The summary button had only a native `title`. It now uses the existing Radix tooltip primitive to show "Open summary" or "Close summary" on hover, without a shortcut hint because none is bound. The focus handoff that moves focus into the pinned summary matched `button[title="Summary"]`; it now matches the trigger's aria-label so resizing into the wide layout keeps focus in the summary. Verified with a hover tooltip test, 359 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Settings as a centered popover

Extracted the settings page body into `SettingsPanel`, leaving `/settings` as a thin route wrapper for deep links. A new `SettingsDialog` listens for `mew:open-settings` and renders that panel in a centered Radix dialog; the rail Settings button and command palette now dispatch that event. "Manage sessions" dispatches `mew:close-settings` before navigating so the dialog does not linger over the sessions page.

Verified with a dialog open/close test, 360 web UI tests, `tsc --noEmit`, a browser screenshot of the centered panel, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Declutter appearance settings

The appearance section used full-size font cards with descriptions and sample sentences, separate rows for theme search and appearance mode, and tall theme cards with descriptions. Font choices are now compact name-plus-`Aa` rows with descriptions on hover, theme search and mode share one row, theme cards keep only the preview and name with the description on hover, and category labels use normal case. The settings nav label is no longer uppercase either. Verified with browser screenshots of both the font and theme parts of the panel, 361 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Even spacing in the theme list

The compact appearance pass left uneven gaps around the theme section: 8px after the search row, 12px under group headers, and 24px between light and dark themes. Category groups now use 12px, group headers 8px of bottom padding, and the light/dark split 20px, giving a consistent 20px rhythm. Verified with a browser screenshot, 361 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Drop appearance section icons

Removed the sparkle from the Theme heading and the sun/moon from the Light themes and Dark themes headings to match the plainer typographic treatment. Verified 361 web UI tests, `tsc --noEmit`, and a rebuilt release Electron bundle. The installed app has not been replaced.
### 2026-11-22: Web @-mention parity, phase one

Moved @-mention parsing and resolution from `mew-tui`/`mew` into `mew-agent::mentions`, where the daemon can use it too. The daemon now resolves mentions on both prompt paths: the visible transcript gets short `<... added to context>` notices and the agent receives inlined skill/subagent content, model markers, and file attachments. `AcceptedEnriched` and `PromptTurn::Parts` carry that split without rewriting persisted history. TUI dispatch now sends raw text instead of resolving locally.

Added `ListMentionCandidates`/`MentionCandidates` to the protocol and client library, plus a grouped inline picker in the web composer for files, skills, models, subagents, and personas. Files currently come from the root directory listing, git status, and flagged files; recursive browsing is still out of scope.

Verified Rust suites for protocol/daemon/client-core/agent/TUI/mew, `just test-js`, `tsc`, `just arch-check`, targeted clippy (with pre-existing unrelated lints allowed), and a rebuilt Electron bundle. The installed app has not been replaced.
### 2026-11-22: Merge local turns into the minimap index

The live minimap did have 33 ticks from the daemon's session index, so loading was working. The real gap was that a non-empty `sessionIndex` fully replaced locally derived turns, leaving a just-started turn off the ruler until the daemon reindexed. The minimap now appends local turns whose ids the index has not seen, and `session-ready` clears the previous session's index before requesting the new one so stale ticks cannot linger. Added a merge regression test; 365 web UI tests, `tsc`, and a rebuilt Electron bundle pass. A stale `sessionRunning` field in an input-area test also had to be removed for `tsc -b` to build. The installed app has not been replaced.
### 2026-11-23: Server-side queued messages and steer interruptions for web and iOS

Moved follow-up queueing and steer interruptions onto `mew-daemon` so connected web and iOS clients stay synchronized through `ServerMessage::SessionQueueChanged`. Added `QueueMode`, `QueuedMessageWire`, and `ClientMessage::{EnqueueMessage, UpdateQueuedMessage, RemoveQueuedMessage}` in `mew-protocol` and `mew-web-client`; backed each session with a FIFO `queued_messages` queue that replays on attach, broadcasts across attached clients, promotes items to live `enqueue_guidance` steer interruptions on demand, and drains sequentially after clean non-cancelled turns in `finish_prompt_turn` / `drain_queued_turns`.

Wired `mew-web-ui` (`useSessionStore`, `InputArea`, and the session route) with a live queued-messages strip (promote to Steer or remove), non-blocking input while busy, and Steer/Queue composer controls; wired `mew-mobile-core` (`MobileQueuedMessage`, `CoreEvent::QueueChanged`, `enqueue_message`, `promote_queued_message`, `remove_queued_message`) and `mew-ios` (`AppStore`, `ChatView`, `ChatBar`, `MockMobileCore`, and `AppStoreEventHandlingTests`).

Verified `mew-protocol` (139 tests), `mew-daemon` `prompt_tests` (6 tests) and `tests::remote_` (5 tests), `mew-mobile-core` `test_translate_session_queue_changed`, `@mew/web-client` `tsc` build and 68 client tests, `mew-web-ui` `tsc --noEmit`, and 66 `input-area`/`store` tests. Full socket/iroh tests in `mew-daemon` and `mew-mobile-core` require un-sandboxed loopback/netmon access, one pre-existing `conversation-minimap` web test fails on text matching, and `just ios-core && just ios-test` remain to regenerate UniFFI Swift bindings and run the Xcode test suite.
### 2026-11-23: Remove control yielding for shared multi-client sessions

Removed `YieldControl`, `ControlYielded`, `/yield`, `control_yielded_by`, `yieldedByClient`, and `YieldBanner` across `mew-protocol`, `mew-daemon`, `mew-client-core`, `mew-ui-model`, `mew-tui`, `mew`, `mew-mobile-core`, `apps/mew-desktop`, `mew-web-client`, `mew-web-ui`, and docs (`slash-commands.md`, `handover.md`, `dev-protocol.md`). Multiple clients already attach to the same daemon `Session` simultaneously and coordinate turns through `turn_lock`, broadcast updates, and `queued_messages`, while client presence indicators remain intact.

Verified `mew-protocol` (139 tests), `mew-client-core` (73 tests across unit, `activity_parity`, `child_questions`, and `job_output`), `mew-ui-model` (14 tests), `mew-tui` `--lib` (324 tests), `mew-daemon` `prompt_tests` (6 tests) and `tests::remote_` (5 tests), `mew-mobile-core` `test_translate_session_queue_changed`, `cargo check` for `mew-daemon`, `mew-mobile-core`, `mew-tui`, and `mew`, `@mew/web-client` `tsc` and 68 client tests, `mew-web-ui` `tsc --noEmit`, and 70 web tests (`store`, `context-indicator`, `input-area`). `mew` binary test compilation (`agent_cwd_tests.rs:472`), `mew-tui --test surfaces` (`solarized-light`), and `mew-desktop` (missing `CEF_PATH` and Metal Toolchain in sandbox) did not pass.
### 2026-11-23: Fix stuck working indicators after SSE stream errors and slow first tokens

When an overloaded provider truncated an SSE stream with `SSE stream ended before the response was complete` or returned a `/compact` slash result, `useSessionStore` (`onProviderEvent` `error`, `onError`, and `onSlashResult`) left open assistant messages without `completedAt` and never cleared streaming flags on `idle`. Meanwhile `TurnItem` computed `live` without checking `isLast`, leaving historical turns stuck on `Working for ...`, and returned early without `liveRow` on a running user prompt awaiting its first assistant message.

Added `finalizeOpenAssistantMessages` and `withAppendedError` in `mew-web-ui/src/stores/session.ts` to stamp `completedAt` and clear streaming flags on errors, slash results, and `idle` activity updates; updated `TurnItem` to gate `live` on `isLast` (default `true`), freeze `endedAt` when settled, and render `liveRow` on an active prompt before the first assistant chunk arrives. Verified `tsc --noEmit` and 61 tests across `store.test.ts` (48) and `turn-item.test.tsx` (13).
### 2026-11-23: Compaction, retry, steered, cancelled status signals and web subagent identicons

Added explicit lifecycle status signals from `mew-agent` and `mew-daemon` through `mew-protocol`, `@mew/web-client`, and `mew-web-ui`, along with deterministic subagent identicons:

- `mew-agent` (`lib.rs`, `turn.rs`): added `AgentEvent::Compacting { active, removed }` emitted before and after auto/forced context compaction.
- `mew-protocol` & `mew-daemon`: added `ServerMessage::SessionCompacting`, `steered: bool` on `UserMessage`, and `cancelled: bool` on `SessionActivityChanged`; replayed active compaction on attach, wrapped `/compact`, translated `AgentEvent::Compacting`, marked live steer guidance and `Steer` queue promotions as `steered: true`, and propagated cancellation state into idle broadcasts.
- `@mew/web-client` & `mew-web-ui`: added `session-compacting`, `steered`, and `cancelled` store bindings, tracked `retryWait` and `compacting` on `useSessionStore`, excluded compaction parts from `splitTurnParts` work folds, rendered collapsible `Context compacted` dividers, `Steered` user pills, `Cancelled` turn indicators, and prioritized live status labels on `TurnItem`. Added deterministic 5×5 FNV-1a `<SubagentIdenticon />` wired into `ConversationSummary`, `RightRail`, `SubagentConversation`, and child `AskUserForm`.

Verified `mew-protocol` (140 tests), `mew-client-core` (73 tests), `mew-daemon` `--lib prompt_tests` (6 tests), `cargo check` across `mew-agent`, `mew-daemon`, `mew-mobile-core`, `mew-tui`, and `mew`, `@mew/web-client` `tsc` and 69 tests, and `mew-web-ui` `tsc --noEmit` and 101 Vitest tests (`turns`, `store`, `subagent-identicon`, `input-area`, `turn-item`). `mew-mobile-core` and `mew-ios` UI parity + identicons remain next.
### 2026-11-23: iOS status lifecycle, compaction/steered/cancelled UI, and subagent identicons

Extended `mew-mobile-core` and `mew-ios` with lifecycle signals, compaction dividers, and deterministic subagent identicons matching the web client:

- `mew-mobile-core` (`events.rs`, `state.rs`, `lib.rs`): added `cancelled: bool` to `CoreEvent::SessionActivityChanged`, added `CoreEvent::{SessionCompacting, RetryWait}`, added `PartKind::Compaction`, `ChatMessage.{steered, cancelled}`, and `MessagePart.compaction_removed`, preserved `Part::Compaction` markers plus `steered`/`cancelled`/live compactions across canonical syncs, and added state/translation tests.
- `mew-ios`: created `SubagentIdenticonView.swift` (same 32-bit FNV-1a 5×5 horizontally symmetric grid and 8-color palette as web) registered in `mew.xcodeproj/project.pbxproj` and wired into `ActivityView` and `AskUserSheet`; updated `AppStore`, `ConversationActivity`, `MessageItemView`, `ChatView`, and `MewTests` for `isCompacting`, `retryWait`, prioritized live status banners, collapsible `Context compacted` dividers (with `/compact` slash-result deduplication), `Steered` user badges, and `Cancelled` turn indicators.

Verified `cargo check -p mew-mobile-core --locked`, non-network unit tests (`state::tests` 10, `test_translate` 6, `registry::tests` 5), and `swiftc -parse` across the 9 edited/created Swift files. Socket/iroh tests in `mew-mobile-core` (`netmon`), `just ios-core` (to regenerate UniFFI Swift bindings/XCFramework), and `just ios-test` remain to be run outside the sandbox.
### 2026-11-23: Anchored LLM compaction summaries, deterministic artifact trails, and live propagation

Implemented Phase 1 of LLM-generated context compaction summaries across `mew-agent`, `mew-protocol`, `mew-daemon`, `@mew/web-client`, `mew-web-ui`, `mew-mobile-core`, and `mew-ios`:

- `crates/mew-agent/src/compaction.rs`, `agent.rs`, `turn.rs`, `lib.rs`: added `compaction_summarize_with_llm` (default `true` on `Agent::new`), anchored iterative summarization via a tool-free `Request` with structured headings (`Goal & Constraints`, `Key Decisions & Rejected Approaches`, `Progress`, `Active Errors / Blockers`, `Next Steps`), opening-task head retention, `/compact [instructions]` support via `compact_context_with_instructions`, 45s provider stream timeout with `CARRIED_USER_MESSAGES` fallback on error/empty output, and deterministic extraction of `<modified-files>`, `<read-files>` (carrying over prior compactions and excluding modified paths), and up to 5 `<failed-commands>`. Updated `render_compaction_summary` to inject any non-empty compaction summary and propagated `summary: Option<String>` on `AgentEvent::Compacting`. Opted 6 `CapturingProvider` request-count/CARRIED_USER_MESSAGES tests out of LLM summarization and added unit tests covering LLM summary + artifact blocks and fallback behavior.
- Protocol & clients (`mew-protocol`, `mew-daemon`, `@mew/web-client`, `mew-web-ui`, `mew-mobile-core`, `mew-ios`): added optional `summary` to `ServerMessage::SessionCompacting`, parsed `/compact [instructions]` arguments in `mew-daemon`, and propagated live summaries into `useSessionStore`, `mew-mobile-core` `CoreEvent::SessionCompacting` / `live_compactions`, and `mew-ios` `AppStore` compaction dividers.

Verified `mew-agent` `--lib -- compact` (21 tests), `mew-protocol` (140 tests), `mew-client-core` (73 tests), `mew-daemon` `--lib prompt_tests` (6 tests), `mew-mobile-core` `--lib` `state::tests` (10) & `test_translate` (6), `cargo check` across `mew-agent`, `mew-daemon`, `mew-mobile-core`, `mew-tui`, and `mew`, `@mew/web-client` `tsc` & 69 tests, `mew-web-ui` `tsc --noEmit` & 68 tests (`store`, `turn-item`), and `swiftc -parse` on `AppStore.swift` & `AppStoreEventHandlingTests.swift`. Full `mew-agent --lib` (non-compaction filter), socket/iroh tests, `just ios-core`, and `just ios-test` were not run in this pass.

### 2026-11-23: Cache-safe stale tool pruning and ingestion-time output offloading (Phase 2)

Implemented Phase 2 context efficiency controls in `crates/mew-agent` without busting warm provider prompt caches:

- `crates/mew-agent/src/prompt_cache.rs` & `agent.rs`: exposed `PromptCacheState::is_prefix_mutation_safe` and `Agent::is_prefix_mutation_safe` delegating to `refresh_is_safe` (true only before the first request, after `set_model_info` resets cache state, or once `PromptCacheRetention::Known` expires; false when warm with `Unknown` retention), plus `Agent::session_dir`.
- `crates/mew-agent/src/compaction.rs`, `turn.rs`: added `prune_stale_tool_outputs` (replaces completed `ToolCall` outputs `> 2_000` bytes older than `compaction_start(messages, keep_turns)` with compact stubs while keeping `ToolCall`/`ToolResult` parts and `call_id` pairing intact) and `sync_pruned_tool_outputs` (syncs pruned stubs into in-memory `self.messages` so subsequent warm turns stay byte-stable without rewriting JSONL history). Wired pre-turn pruning in `turn_loop` only when `!force && self.is_prefix_mutation_safe()`, plus threshold-boundary pruning inside `fit_request_context_with_events` right before full auto-compaction so requests brought back within threshold skip full LLM summarization.
- `crates/mew-agent/src/compaction.rs`, `tools.rs`: added `offload_large_tool_output` in `execute_tool_calls` before tool outputs enter history — spills outputs `> 48_000` bytes to `<session_dir>/tool_outputs/<sanitized_call_id>.txt` and returns a 6,000-char head + 4,000-char tail preview with file path (or head/tail truncation fallback when no session directory is attached or writing fails).

Verified after formatting (`cargo fmt -p mew-agent -- --check`) with `RUSTC_WRAPPER=""`: `mew-agent --lib` `-- compact` (24 passed), `-- prompt_cache` (2 passed), `-- prune` (3 passed), `-- offload` (2 passed), `cargo clippy -p mew-agent --locked --all-targets -- -D warnings`, and `cargo check -p mew-agent -p mew-daemon -p mew --locked`. Note: running the unfiltered `mew-agent --lib` suite inside the sandbox failed on 11 pre-existing Seatbelt/process-group isolation tests (`sandbox_apply: Operation not permitted`) prior to the formatting pass (337 passed).

### 2026-11-23: Move compaction prompt and handoff prefix to mew-prompts VFS

Moved the checkpoint compaction prompt and handoff wrapper out of inline strings in `mew-agent` into `crates/mew-prompts/resources/compact/` (`prompt.md` and `summary_prefix.md`), blending Codex's domain-agnostic `CONTEXT CHECKPOINT COMPACTION` / `summary_prefix.md` handoff framing with Mew's anchored `Previous Summary` merge rules, fixed markdown headings, artifact-tag rules, and `Focus Instructions`. Exposed `mew_prompts::compact::{prompt, summary_prefix}`, registered `"compact_prompt"` and `"compact_summary_prefix"` in `mew_prompts::inventory`, and wired them into `build_summarization_request` and `render_compaction_summary` (leaving `CARRIED_USER_MESSAGES` fallback summaries unwrapped and persisted `CompactionPart.summary` unchanged for UI display). Verified with `cargo fmt`, `cargo test -p mew-prompts --locked` (66 passed), `cargo test -p mew-agent --locked --lib -- compact` (24 passed), and `cargo clippy -p mew-prompts -p mew-agent --locked --all-targets -- -D warnings`.

### 2026-11-24: Fall back to last_message when session summary is missing

Added `last_message?: string` to `SessionInfo` (`mew-protocol` and `@mew/web-client`), populated it in `mew-daemon` from active `agent.messages` and from the tail of idle `session.jsonl` logs (latest non-empty, non-synthetic user or assistant text, truncated to 160 chars), and wired `mew-web-ui` (`session-rail.tsx`, `session-search.ts`) to fall back to `last_message` when no session summary exists (skipping it when it matches the title). Verified with `cargo test -p mew-protocol`, `cargo test -p mew-daemon listing_`, `cargo clippy -p mew-protocol -p mew-daemon --all-targets -- -D warnings`, `just build-js`, `@mew/web-client` and `mew-web-ui` `tsc --noEmit`, and `mew-web-ui` vitest (49 files, 407 tests).

### 2026-11-24: Marquee overflowing session titles and use sentence case for generated titles

Added `SessionTitle` in `mew-web-ui/src/components/session-rail.tsx` to pan overflowing conversation titles back and forth on row hover at a constant `40px/s` linear speed (with `700ms` end pauses, a `200ms` ease-out reset on mouse leave, and `prefers-reduced-motion: reduce` support), and updated `generate_session_title` in `crates/mew-daemon/src/lib.rs` to request sentence case. Verified with `cargo test -p mew-daemon automatic_title_and_summary_use_auxiliary_provider_requests`, `cargo clippy -p mew-daemon --all-targets -- -D warnings`, `mew-web-ui` `tsc --noEmit`, and `mew-web-ui` vitest (50 files, 410 tests).

### 2026-11-24: Animate composer steer/queue/stop action buttons

Added `.mew-action-slot` in `mew-web-ui/src/index.css` and `ActionSlot` in `mew-web-ui/src/components/input-area.tsx` so the composer's `Steer`, `Queue`/`Send`, and `Cancel` buttons smoothly expand and collapse horizontally (`grid-template-columns: 0fr -> 1fr`, `scale`, `opacity`, and `margin-left` using `--motion-menu` and `--ease-out`, with a `35ms` stagger on `Steer` and `prefers-reduced-motion: reduce` support) while keeping `aria-hidden` and `tabIndex` clean during exit. Verified with `mew-web-ui` `tsc --noEmit` and vitest (50 files, 411 tests).

### 2026-11-24: Fix Antigravity provider hijack, premature UI reset on new chat failure, and replay text cap

- `crates/mew/src/setup/providers.rs` (`resolve_model`): resolved explicit `known_provider/model` prefixes directly regardless of `provider_flag` and restricted `Catalog::lookup` bare-model reassignment to the built-in `"opencode-zen"` fallback default (removing the duplicated `/` branch and preventing `antigravity`, custom, or non-catalog providers from being hijacked by colliding `models.dev` IDs such as `opencode/gemini-4-hydrogen`). Expanded `resolve_model_keeps_antigravity_when_catalog_lists_same_model_id`.
- `crates/mew-agent` (`turn.rs`, `tests.rs`): normalized `replay_improved` comparison across differing `(size, limit)` scales via `u128` cross-multiplication so compaction is accepted when switching from text-dominated (`384 KiB`) to frame-dominated (`16 MiB`) limits, and checked `fallback_provider.replay_budget(&fallback_request)` before calling `stream()` on fallback models. Added `replay_budget_compaction_accepts_ratio_improvement_across_limit_scales` and `fallback_provider_respects_replay_budget_before_streaming`.
- `crates/mew-agy` (`transcript.rs`, `provider.rs`, `tests/provider.rs`, `tests/transcript.rs`): exported `MAX_REPLAY_TEXT` (`384 * 1024`), added `build_prompt_blocks` and a borrowing `PromptFrame` serializer to avoid cloning `prompt` blocks, added a text-only `CountWriter` fast path in `replay_budget`, enforced `text_size <= MAX_REPLAY_TEXT` with `tracing` size diagnostics in `AgyProvider::stream` (covering `stream` and `stream_auxiliary`), and skipped duplicate `ReplayPart::Compaction` emission when a compaction message already carries a synthetic prefix-rendered `Part::Text` summary. Added `stream_and_auxiliary_reject_oversized_text_replay_before_spawning` and `prefixed_rendered_compaction_summary_is_not_duplicated`.
- `mew-web-ui`: unified `transientSessionState()` / `resetSessionState()` / `clearSession()` in `stores/session.ts` so `session-ready` applies resets atomically in one `setState` without wiping daemon-global `projects`, removed the leftover premature `store.reset()` in `lib/hooks.ts` (`useSessionAttach`), updated `routes/settings.sessions.tsx` to use `clearSession()`, and extracted `createAndOpenSession` (`lib/session-actions.ts`) across `session-rail.tsx`, `chat-surface.tsx`, `command-palette.tsx`, and `routes/__root.tsx` using `sonner` toast error reporting and stale-location guards. Updated/added tests in `store.test.ts`, `session-rail-collapse.test.tsx`, and `session-reconnect.test.tsx`.

Verified `cargo test --locked -p mew-agent --lib -- replay_budget` (7 passed), `cargo test --locked -p mew-agent --lib -- fallback` (7 passed), `cargo test --locked -p mew-agy -- --test-threads=1` (all 9 binaries passed: 22 unit + 80 integration passed, 6 ignored), `cargo clippy --locked -p mew-agy -p mew-agent -- -D warnings`, `cargo fmt --check -p mew-agy`, `rustfmt --edition 2021 --check` on `crates/mew/src/setup/providers.rs` and `crates/mew-agent/src/tests.rs`, `cargo build --locked -p mew`, and `mew-web-ui` `tsc --noEmit`, vitest (50 files, 413 tests), and `tsc -b && vite build`. Note: `cargo test --locked -p mew --bin mew` remains blocked by an unrelated pre-existing compile error at `crates/mew/src/setup/agent_cwd_tests.rs:472`.

### 2026-11-24: Track active session running state directly in web UI store

Added `sessionActivity` to `useSessionStore` (`mew-web-ui/src/stores/session.ts`) so `onSessionActivityChanged` updates the active session's live running/idle state directly even before `listSessions()` populates `availableSessions`, `setAvailableSessions` preserves live `sessionActivity` on the confirmed session entry instead of letting an in-flight `listSessions()` response overwrite `"running"` with `"idle"`, and `sessionActivity` clears to `null` on `close`, `resetSessionState()`, and `clearSession()`. Switched `InputArea` (`mew-web-ui/src/components/input-area.tsx`) onto `selectSessionRunning`, and added coverage in `store.test.ts` and `turn-item.test.tsx`. Verified with `mew-web-ui` `tsc --noEmit`, vitest (50 files, 415 tests), and `tsc -b && vite build`.

### 2026-11-24: Abandon pending AGY tool handoffs when an agent turn exits

Fixed `Error: provider stream: provider error: AGY continuation contract or history changed` on follow-up prompts sent immediately after `max turns exceeded (100 turns)` (or other early `turn_loop` exits / fallback switches following a `Finish::ToolUse` handoff). Added `Provider::abandon_pending` (`mew-provider`), implemented `Session::abandon` and `AgyProvider::abandon_pending` (`mew-agy`) to cancel the handoff watcher and shut down the idle subprocess without cancelling the caller's turn token or relaxing `continuation` integrity checks, forwarded `abandon_pending` in `LocalAgyProvider`, `Router`/`Routed`, and `AgyFixtureProvider`, and invoked it at the end of `Agent::run_loop` (keeping `ev_tx` open until cleanup completes) and on fallback provider swaps in `Agent::turn_loop`. Added `abandon_pending_cleans_up_handoff_without_cancelling_turn_token_and_allows_next_turn` (`crates/mew-agy/tests/provider.rs`), `test_router_and_routed_forward_abandon_pending_to_all_tiers` (`crates/mew-provider-router/src/lib.rs`), and `max_turns_after_tool_handoff_abandons_pending_provider_state_for_next_turn` (`crates/mew-agent/src/tests.rs`).

Verified `cargo test --locked -p mew-agy -- --test-threads=1` (103 passed across 9 binaries, 6 ignored), `cargo test --locked -p mew-provider-router` (8 passed), `cargo test --locked -p mew-agent --lib` targeted tests (`max_turns_after_tool_handoff_abandons_pending_provider_state_for_next_turn`, `cancelling_a_child_provider_request_does_not_cancel_a_sibling_turn`, `provider_cancellation_closes_workspace_approval_without_writing`: 3 passed), `cargo clippy --locked -p mew-provider -p mew-agy -p mew-provider-router -p mew-agent -- -D warnings`, `cargo fmt --check -p mew-provider -p mew-agy -p mew-provider-router`, `rustfmt --edition 2021 --check crates/mew-agent/src/tests.rs crates/mew/src/setup/antigravity.rs`, and `cargo build --locked -p mew`. Note: `rustfmt --check` on `crates/mew-agent/src/turn.rs` only reports pre-existing unedited formatting at line 1273.

### 2026-11-24: Drive local Antigravity over ACP instead of a CLI stream

Replaced the one-shot `agy` CLI stream with the CLI's `acp` JSON-RPC mode across `crates/mew-agy`:

- `stream.rs`: `CliStream`/`CliEvent` became `AcpStream`/`AcpFrame`, parsing responses, notifications, and server requests and rejecting oversized or non-JSON-RPC frames.
- `session.rs`: one persistent ACP session drives `session/new` (falling back to `session/new` plus replay when resume is rejected), `session/prompt` turns, permission replies, tool-call gating, and `abandon` for a handoff that will not be completed; process supervision, cancellation and the MCP tool bridge stay client-owned.
- `transcript.rs`: `prompt_blocks` emits ordered text and image resources instead of one JSON text block, and `MAX_REPLAY_TEXT` (384 KiB) keeps `agy acp` from tail-truncating prompt blocks.
- `provider.rs`: implements `Provider::abandon_pending`, tearing down the handoff watcher and idle subprocess without cancelling the caller's turn token; `mew-provider-router` forwards it and `mew-agent` calls it when a turn loop exits or switches to a fallback provider.
- `setup/antigravity.rs` and `setup/providers.rs`: discover effort variants from the CLI, group them into one model with thinking variants, resolve `agy_effort`, build the local provider, and locate `agy` through PATH and the standard install dirs. Antigravity is vision-capable now that prompts carry image resources, `mew auth status` reports the CLI when it is installed, and `resolve_model` keeps an explicitly named provider that offers the model.

### 2026-11-24: Persistent multi-turn ACP sessions, `session/resume`, and delta replay budgets in `mew-agy`

Switched `mew-agy` from tearing down the ACP process and replaying full `mew_transcript_v1` JSON on every turn to persistent ACP sessions (`mcp.rs`, `transcript.rs`, `session.rs`, `provider.rs`):

- Added `McpServer::unquiesce` (`mcp.rs`) and `PersistentOptions` / `Session::new_persistent` / `Session::prompt` / `Phase::Ready` (`session.rs`) so a live `agy acp` subprocess stays open across user turns, sends delta prompts via `session/prompt`, switches models mid-session via `session/set_model`, sends `session/close` on clean idle shutdown, and reattaches across idle exit or `abandon_pending` via `session/resume` with in-process fallback to `session/new` plus replay when `session/resume` is rejected.
- Added `Continuity` tracking (`acp_session_id`, non-model `session_contract`, `history`, `after_abandon`) and `build_delta_prompt_blocks` / `delta_replay_budget` (`transcript.rs`, `provider.rs`) so `replay_budget` measures only the unseen delta when history is a pure continuation and falls back to full `mew_transcript_v1` replay when `system`/`tools`/`supports_vision` or the prior prefix changes.
- Added tests: `persistent_session_handles_multiple_prompt_turns_and_model_switch` and `resume_falls_back_to_session_new_with_replay_when_resume_is_rejected` (`crates/mew-agy/src/session.rs`), `persistent_session_reuses_process_and_sends_delta_prompt_across_turns` and `persistent_session_resumes_after_idle_exit_and_after_abandon_pending` (`crates/mew-agy/tests/provider.rs`), and `multi_turn_agy_with_large_tool_outputs_skips_pruning_and_reuses_process` (`crates/mew-agent/src/tests.rs`).

Verified `cargo test --locked -p mew-agy -- --test-threads=1` (107 passed across 9 binaries, 6 ignored), `cargo test --locked -p mew-agent --lib` targeted tests (`max_turns_after_tool_handoff_abandons_pending_provider_state_for_next_turn`, `multi_turn_agy_with_large_tool_outputs_skips_pruning_and_reuses_process`, `replay_budget` [7 passed], `cancelling_a_child_provider_request_does_not_cancel_a_sibling_turn`: 10 passed), `cargo clippy --locked -p mew-provider -p mew-agy -p mew-provider-router -p mew-agent -- -D warnings`, `cargo fmt --check -p mew-agy`, `rustfmt --edition 2021 --check crates/mew-agent/src/tests.rs`, and `cargo build --locked -p mew`. Note: this `CURRENT.md` entry supersedes nothing in the earlier `2026-11-24` ACP/abandon notes; remember the local `/Applications/mew.app` bundle was last built earlier and would need a rebuild (`just desktop-electron-install` etc.) if testing the installed app directly.

### 2026-11-25: Map `--color-blue-fg` in `@theme inline` so sidebar running dots render

Added `--color-blue-fg: var(--blue-fg);` inside `@theme inline` in `mew-web-ui/src/index.css` so Tailwind v4 emits `.bg-blue-fg` for the pulsing running indicator (`StatusDot`) and blue group swatch in `mew-web-ui/src/components/session-rail.tsx`. Verified with `mew-web-ui` `tsc --noEmit`, vitest (50 files, 415 tests), `tsc -b && vite build`, and confirmed `.bg-blue-fg{background-color:var(--blue-fg)}` in `mew-web-ui/dist/assets/index-qjjtHIA3.css`.

Verified with `cargo clippy --all -- -D warnings` (with `CEF_PATH` set), `cargo test -p mew-agy -- --test-threads=1` (107 passed, 6 ignored), `cargo test -p mew-session -p mew-protocol` (179 passed), `cargo fmt --check`, and `just arch-check` on rustc 1.100.0.

### 2026-11-24: Keep a paired remote device authorized after its invite is consumed

`remote pairing credentials were rejected` came back on every connection after the first successful pairing. Pairing tokens are single use: `RemoteAccessStore::authorize_token` deletes the record it matches, and both clients kept replaying the same credential, so the daemon had nothing left to match and never consulted the device record the invite had created.

- `RemoteAccessStore::authorize_peer` (`crates/mew-daemon/src/remote.rs`) tries the supplied token and then falls back to the paired-device record, so an already paired node reconnects instead of being rejected. The token still bootstraps registration only and stays single use: a different node, an unknown token, and a revoked device are all still refused. `MewIrohHandler::accept` and the `policy_tests` authorizer closure now call it instead of each branching on the token themselves.
- `mew-mobile-core` forgets the consumed credential. `MobileCore.registry` is now `Arc<Mutex<DaemonRegistry>>` so a connection task can reach it, `DaemonRegistry::clear_pairing_token` persists the removal with the same rollback-on-save-failure shape as `rename`, and `connect_and_run` clears the token in place once the handshake succeeds so the reconnect loop stops replaying it.

Tests: `a_paired_device_reconnecting_with_a_consumed_token_stays_authorized`, `a_consumed_token_does_not_authorize_an_unpaired_node`, and `a_revoked_device_cannot_return_with_a_stale_token` (`crates/mew-daemon/src/remote.rs`); `iroh_pairing_token_is_single_use_but_the_paired_device_reconnects` (`crates/mew-daemon/tests/iroh.rs`, which also folds the two existing iroh tests onto a shared `connect_ws` helper); `clearing_a_consumed_pairing_token_persists`, `a_failed_token_clear_keeps_the_saved_credential`, and `clearing_a_token_for_an_unknown_daemon_fails` (`crates/mew-mobile-core/src/registry.rs`); `pairing_with_an_invite_clears_the_consumed_credential` (`crates/mew-mobile-core/tests/m1_integration.rs`). Both new integration tests were confirmed to fail with the fix reverted.

Verified `cargo test -p mew-daemon --features iroh --lib` (145 passed, 1 ignored), `cargo test -p mew-daemon --features iroh --test iroh` (3 passed), `cargo test -p mew-mobile-core --lib` (81 passed), `cargo test -p mew-mobile-core --features test-harness --test m1_integration pairing_with_an_invite` (1 passed), `rustfmt --edition 2021 --check` on every touched file, `cargo clippy -p mew-mobile-core --features test-harness --lib --test m1_integration --no-deps -- -D warnings`, and `cargo clippy -p mew-daemon --features iroh --all-targets --no-deps -- -D warnings -A clippy::nonminimal_bool`. Pre-existing and left alone: `clippy::nonminimal_bool` in `crates/mew-daemon/src/session.rs` and `crates/mew-tools/src/browser.rs`, and `crates/mew-mobile-core/tests/m0_spike.rs` does not compile under the opt-in `test-harness` feature (its `DaemonSettings` pattern predates the `automation`/`remote` fields added in `4a5d3abc`).

### 2026-11-24: Move the top-level turn cap out of `MEW_MAX_TURNS` and into `config.toml`

The agent's per-prompt turn cap was the only agent-loop limit with no config
counterpart: `Agent::new` parsed `MEW_MAX_TURNS` directly, defaulting to 250.
That made it process-wide, invisible to the config layering, and impossible to
set per project or per session.

- `mew-config`: `Config::max_turns` (default 250, `0` removes the cap). Being a
  top-level key it also keeps `MEW_MAX_TURNS` working through the standard `MEW_`
  environment layer, so existing setups and eval scripts are unaffected.
- `mew-agent`: `Agent::new` no longer reads the environment and defaults the
  field to `None` (unlimited). Callers own the policy: `setup::agent` applies
  the configured value, the subagent runner applies the def's own `max_turns`.
- `crates/mew/src/setup/agent.rs`: `agent.max_turns = (cfg.max_turns > 0)
  .then_some(cfg.max_turns)` next to the orchestration wiring, which covers
  both `mew run` and daemon sessions.
- `evals/run.py`: `--max-turns` now writes `max_turns` into the generated
  `config.toml` instead of exporting an env var, so evals exercise the same
  path users do.
- `docs/getting-started/configuration.md` (and the site copy): documented the
  field. `MEW_MAX_TURNS` was never documented and is gone.

Also fixed a pre-existing compile error that blocked `cargo test -p mew --bins`
at this commit: `crates/mew/src/setup/agent_cwd_tests.rs:472` compared
`&PathBuf` with `PathBuf` (`*p != plans_root`); now `**p != plans_root`.

Tests: `test_max_turns_default_and_override` and
`test_env_var_overrides_max_turns` (`crates/mew-config/src/lib.rs`),
`configured_max_turns_reaches_the_agent_and_zero_disables_the_cap`
(`crates/mew/src/setup/agent_cwd_tests.rs`), and
`test_turn_limit_lands_before_the_first_table` (`evals/tests/test_runner.py`).

Verified `cargo test -p mew-config` (141 passed), `cargo test -p mew --bins`
(231 passed, 1 ignored), the three new tests, `cargo test -p mew-agent --lib`
(367 passed; the 3 failures are environment-only and unrelated: one needs the
`mew-python-helper` binary and two AGY fixture tests fail identically with the
old `max_turns` default restored), `cargo fmt --check`, and the evals suite
(`python3.14 -m unittest discover`, 15 passed). Pointed `MEW_CONFIG_DIR`,
`MEW_DATA_DIR`, `MEW_CACHE_DIR`, and `MEW_SESSION_DIR` at a temp dir for the
Rust runs; without that three `setup::providers` tests read the real
`~/.config/mew` and fail. Left `MEW_GOAL_MAX_CONTINUATIONS`
(`crates/mew-agent/src/turn.rs`) alone; it has the same shape and deserves its
own change.

### 2026-11-24: Restore the iOS core build (netdev 0.46.3 does not compile for iOS)

`just ios-core` failed on `aarch64-apple-ios` with `cannot find type in6_ifreq in crate libc`. netdev 0.46.3 (pulled by netwatch 0.19.3, itself required by iroh 1.4.1) declares `src/os/darwin/ipv6_addr_flags.rs` for every apple target, but that file uses `libc::in6_ifreq`, which libc defines only under `#[cfg(target_os = "macos")]`. netdev 0.47.0 gates the module with `#[cfg(target_os = "macos")]`, and netwatch 0.19.3 requires `netdev ^0.46.1` with no 0.19.x release reaching 0.47, so the fix is the iroh bump: 1.5.0 requires netwatch 0.20.2, which requires `netdev ^0.47.0`.

`cargo update -p iroh --precise 1.5.0` also moved iroh-base/iroh-dns/iroh-relay to 1.5.0, netwatch and portmapper to 0.20.2, noq to 1.5.0, and collapsed the two netdev pins (0.45.1 and 0.46.3) into a single 0.47.0.

Verified `IPHONEOS_DEPLOYMENT_TARGET=17.0 cargo check -p mew-mobile-core --target aarch64-apple-ios` and `--target aarch64-apple-ios-sim`, `cargo check -p mew`, `cargo check -p mew-client-iroh -p mew-daemon --features mew-daemon/iroh --tests`, `cargo test -p mew-daemon --features iroh --test iroh` (3 passed), and `cargo test -p mew-mobile-core --features test-harness --test m1_integration pairing_with_an_invite` (1 passed). Not verified here: `mew-desktop` needs a newer toolchain (gpui uses the unstable `cold_path` feature on 1.94.0), and a full workspace check needs `CEF_PATH` for `cef-dll-sys`. Pre-existing at HEAD and untouched: `crates/mew-tui/tests/client_flow.rs` does not compile because its `ServerMessage` literal predates the `steered` field added in `4a5d3abc`.

### 2026-11-24: Link libresolv in the iOS app

With the core compiling again, the iOS app failed to link with `Undefined symbol: _res_9_getservers`. netdev 0.47.0 gained `src/os/ios/dns.rs` (behind its `gateway` feature, which netwatch enables), which resolves system DNS through libresolv's `res_9_ninit` / `res_9_getservers` / `res_9_ndestroy`. netdev declares `#[link(name = "resolv")]`, but that only guides rustc-driven links: `mew-mobile-core` ships as a staticlib, so the app's linker has to name the library itself.

Added `.linkedLibrary("resolv")` to the `MewMobileCore` target's `linkerSettings` in `mew-ios/MewMobileCore/Package.swift`, beside the existing `z` and `iconv` entries that follow the same rule.

Verified that `nm -u` on both release archives lists exactly `_res_9_ninit`, `_res_9_getservers`, and `_res_9_ndestroy` as undefined, that all three are exported by `libresolv.tbd` in the iPhoneOS SDK, that `-lresolv` reaches the app link line, and that `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphoneos -destination generic/platform=iOS` and the arm64 simulator equivalent both report BUILD SUCCEEDED with no undefined symbols. Running the `ios-core` steps also regenerated `mew_mobile_core.swift` and `mew_mobile_coreFFI.h`, which had drifted: the checked-in bindings predated the queue/steer APIs (`enqueue_message`, `promote_queued_message`, `remove_queued_message`, ...).

Known limitation left alone: the recipe only builds arm64 slices, so a simulator build that also targets x86_64 (for example `generic/platform=iOS Simulator` without `ARCHS=arm64`) fails with undefined uniffi symbols, since ld discards the arm64 archive.

### 2026-11-25: Inherit login shell environment in supervised daemon and launch login shells in `mew-pty`

When desktop shells launch from Finder or Spotlight, the inherited OS environment lacks shell startup additions (`~/.zprofile`, `~/.zshrc`, `mise`, Homebrew, `~/.cargo/bin`). Added `crates/mew-desktop-supervisor/src/shell_env.rs` and wired `resolve_daemon_env` into `spawn_daemon` so supervised local daemons capture the user's login interactive shell environment (`$SHELL -l -i -c` with NUL-delimited sentinel markers and a 4s timeout), merge `PATH` with shell entries first, drop ephemeral shell variables (`PWD`, `OLDPWD`, `SHLVL`, `_`, `TERM`), and preserve explicit `MEW_*` overrides (with `MEW_SKIP_LOGIN_SHELL_ENV=1` opt-out). Also updated `PtySession::spawn` in `crates/mew-pty/src/lib.rs` to pass `-l` for POSIX and Fish login-capable shells.

Verified `cargo fmt --check -p mew-desktop-supervisor -p mew-pty`, `cargo test --locked -p mew-desktop-supervisor -p mew-pty` (21 and 7 passed), `cargo clippy --locked -p mew-desktop-supervisor -p mew-pty -- -D warnings`, and `cargo build --locked -p mew`.

### 2026-11-25: Let remote clients report their real client kind

Starting a chat from the iOS app failed with `remote connections must identify as client_kind=remote`. The daemon rejected any `NewSession` / `NewSessionInGroup` / `AttachSession` whose `client_kind` was not exactly `ClientKind::Remote` on a scoped remote connection, but `mew-mobile-core` sends `ClientKind::Mobile`, and a phone only ever connects over the remote transport, so the `Mobile` variant was unreachable in practice and presence could never show a phone as a phone.

The guard added nothing: the capability it protects is already transport-derived. Both attach branches only add a session to `confirmed_desktop_sessions` when `client_kind == ClientKind::Desktop && !legacy_iroh && remote_scope.is_none() && remote_authorizer.is_none()`, which a remote connection can never satisfy. Removed the blanket kind check from `handle_connection_with_authorizer`; the client's declared kind now stays descriptive, so presence reports the device that actually attached. The legacy-iroh `Desktop` rejection is untouched.

Test: `policy_tests::a_phone_over_the_remote_transport_keeps_its_own_client_kind` attaches with `ClientKind::Mobile` over a paired scoped connection, expects `SessionReady`, and asserts presence reports `Mobile`. Restoring the guard makes it fail with the original message. `docs/using-mew/ios-app.md` drops the two now-fixed limits (replayed invite, client kind) and documents the single-use, 120-second invite instead.

Verified `cargo test -p mew-daemon --features iroh --lib` (146 passed, 1 ignored), `rustfmt --edition 2021 --check` on both touched files, and `cargo clippy -p mew-daemon --features iroh --all-targets --no-deps -- -D warnings -A clippy::nonminimal_bool`.

### 2026-11-25: Interactive web/Electron terminal using `ghostty-web`

Wired the daemon's existing PTY terminal protocol (`terminal_open`, `terminal_input`, `terminal_resize`, `terminal_close` -> `terminal_opened`, `terminal_output`, `terminal_exited`, `terminal_error`) into `mew-web-client/src/index.ts` and added protocol unit tests in `mew-web-client/src/__tests__/client.test.ts`.

Added `ghostty-web` (`0.4.0`) to `mew-web-ui`, created `mew-web-ui/src/components/terminal-panel.tsx` (lazy WASM init, `FitAddon` + `ResizeObserver` sizing, live CSS-token theme sync via `MutationObserver`, UTF-8 input/output forwarding, session-scoped restart/close lifecycle, and collapsible background jobs drawer), and replaced the `TerminalWorkbenchPanel` placeholder in `mew-web-ui/src/components/right-rail.tsx`. Added component tests in `mew-web-ui/src/__tests__/terminal-panel.test.tsx`.

Verified `pnpm --filter @mew/web-client test` (70 passed), `pnpm --filter @mew/web-client build`, `pnpm --filter @mew/web-client exec tsc --noEmit`, `pnpm --filter mew-web-ui test` (51 files, 418 passed), and `pnpm --filter mew-web-ui build`.


### 2026-11-25: iOS Phase 1 UI polish and simplified font stack

Replaced the bundled iOS font stack with `InstrumentSans-VF.ttf` (`InstrumentSans-Regular`) alongside `IoskeleyMono-Regular.ttf` and `IoskeleyMono-Medium.ttf`, dropping the unused MiSans, Banga, Junicode, OFL Goudy, and Garamontio font files from `mew-ios/mew/Fonts/`, `Info.plist`, `project.yml`, and `mew.xcodeproj/project.pbxproj`. Simplified `MewFontChoice` in `mew-ios/mew/AppStore.swift` to `Instrument Sans` (default), `SF` (system), and `New York` (system serif), updated `MewMarkdownTheme.swift` to use `fontChoice.uiFont(_:)` so `New York` applies to `SwiftStreamingMarkdown` prose/headings too, and removed the dead `MewFontChoice.apply()` helper.

Completed Phase 1 visual polish and bug fixes across `mew-ios/mew/`:
- Removed the bubble background from `StreamingBubble` and replaced fixed `320`/`360` message widths with adaptive layout in `MessageItemView.swift` so streaming and committed assistant messages share the same flat editorial layout.
- Unified monospace rendering on `Ioskeley-Mono` (`Font.mewMono(_:)`) across `ToolCallRow`, `ReviewDiffView`, `PermissionSheet`, `FileBrowserSheet`, and `ActivityView`/`JobOutputView`, and added `.monospacedDigit()` on cost, context %, diff delta, and badge counters.
- Updated `RootView.alertBanner` from hardcoded `.black.opacity(0.85)` to `.regularMaterial` with semantic foreground colors and a subtle hairline border; removed unused bubble/permission color tokens from `Theme.swift`.
- Cleaned up `ChatView.swift` and `ChatBar`: removed dead `sendOrCancelButton` and `modelPicker` properties on `ChatView`, wrapped `ChatBar` row 2 metadata/control chips in a horizontal `ScrollView` so `Steer`/`Queue`/`Stop` don't crowd narrow screens, added active state tinting on `permissionModeChip` and `personaChip`, added a floating glass jump-to-bottom button when scrolled up, and unified `PermissionSheet`, `AskUserSheet`, and `GoalProposalSheet` under a single `ActivePromptSheet` `.sheet(item:)` modifier.

Updated `PhoneSettingsTests.swift` for the simplified `MewFontChoice` cases and verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' test` (140 tests passed, 0 failures).

### 2026-11-25: iOS Phase 2 polish, Lottie mascot, work folding, and streamlined Settings

Applied Apple Fluid Interfaces and material hierarchy polish across `ChatView`, `TodoPanelView`, `MessageItemView`, and `SettingsView`:
- **`TodoPanelView.swift`**: defaulted `isExpanded` to `false` as a compact pill showing the active `in_progress` task title (or `"Tasks"`) and `done/total` count with `.monospacedDigit()`; switched from translucent `.opacity(0.7)` to `.regularMaterial` (with `Color(.secondarySystemBackground)` fallback under Reduce Transparency), a `0.5pt` hairline border, and a critically damped spring (`response: 0.3, dampingFraction: 1.0`).
- **Work folding & message actions (`ConversationActivity.swift`, `MessageItemView.swift`)**: updated `ConversationItem.grouped` so consecutive assistant `.reasoning` and `.toolCall` parts collapse together into `WorkGroupRow` (summarized via `ToolActivity.workSummary`, e.g., `"2 thoughts · 2 tool calls"`), revealing nested reasoning and tool calls along a `1.5pt` hairline rail when expanded; added a quiet `Copy` button and context menu on settled assistant text messages.
- **Lottie Mascot (`MascotView.swift`, `mew-ios/mew/Mascot/`)**: bundled the `dark-ink` and `light-ink` status Lottie animations (`thinking`, `working`, `searching`, `waiting`, `reading-files`, `editing-code`, `shell-command`, `running-tests`, `retrying`, `python`, `neutral.png`) and added `airbnb/lottie-spm` (`4.6.1` resolved). Replaced generic `ProgressView` / `TypingDot` / `cat.fill` placeholders in `ChatView.liveStatusBanner`, `StreamingBubble`, and `ChatView.emptyState` (`"What can we work on?"`) with `MascotView` (falling back to static `neutral.png` when Reduce Motion is enabled).
- **Bottom scroll edge fade & composer contrast (`ChatView.swift`)**: added a bottom `LinearGradient` behind the floating glass `ChatBar` inset so scrolled transcript content fades cleanly before reaching the bar's bottom edge, and rendered `ChatBar.modelPickerLabel` in `.primary` with a `.secondary` chevron.
- **`SettingsView.swift`**: consolidated into 4 sections (`Appearance`, `Feedback & Review`, `Machines`, `About`) with SF Symbol labels, inline segmented theme picker, inline chat font picker with live typography preview, and tap-to-copy `Phone identity` in `Machines`.

Updated `ConversationActivityTests.swift` and verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' test` (140 tests passed, 0 failures).

### 2026-11-25: Streamline iOS Chats list and enable inline markdown selection

- **`MessageItemView.swift`**: removed `.contextMenu` from `assistantContent` (which intercepted long-presses from `SwiftStreamingMarkdown`'s selectable `UITextView`) and added `.textSelection(.enabled)` to `MarkdownView` and `StreamedMarkdownView` so inline text and code blocks can be selected directly while keeping the one-tap `Copy` button.
- **`SessionRailView.swift`**:
  - Hid the top machine filter bar when `store.daemons.count <= 1`.
  - Moved `"Show archived"` / `"Hide archived"` from a full-width top toggle row into a quiet button at the bottom of the list so `Today` starts at the top.
  - Replaced the icon-heavy metadata row (folder icon, dollar/memory icons, wrapped cost/context numbers, `"Idle"` label, and hollow idle circles) with a single quiet subtitle line (`folder · machine · non-idle state`), showing status dots and state words only for `running`, `active`, or `offline` sessions while preserving pending permission/question badges.

Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`140` tests passed, `0` failures).

### 2026-11-25: Full-turn work folding on iOS, inline namespace mentions, and `@` autocomplete

- **Full-turn work folding (`ConversationActivity.swift`, `MessageItemView.swift`, `ConversationActivityTests.swift`)**: updated `ConversationItem.grouped` to skip whitespace-only `.text`/`.reasoning` parts and fold all parts of an assistant turn run up through its last `.toolCall` or `.reasoning` part (including intermediate narration between tool calls) into a single `WorkGroupRow`, keeping only the trailing answer outside the fold. Added `.text` narration rendering inside `WorkGroupRow`.
- **Keep `@skill:` / `@model:` / `@subagent:` inline (`crates/mew-agent/src/mentions.rs`)**: stopped stripping valid `@skill:`, `@model:`, and `@subagent:` tokens from `display` and `enriched` and stopped appending `<... added to context>` / `<... referenced>` lines to `display`, while continuing to append the full resolved blocks to `enriched` for the model.
- **iOS `@` mention autocomplete & `@file` insertion (`mew-ios/mew/ChatView.swift`)**: added a floating `.regularMaterial` `@` mention suggestion popover above `ChatBar` matching workspace files/folders (fetched lazily from `store.directoryListings`) and `@model:<provider>/<model>`, and updated `FileBrowserSheet` file picks to insert `@<relative-or-full-path> `.

Verified `RUSTC_WRAPPER="" cargo test -p mew-agent mentions` (`13` passed, `0` failed) and `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`140` passed, `0` failed).

### 2026-11-25: Fix Rust mention stripping and iOS UX paper cuts

- **`crates/mew-agent/src/mentions.rs`**: preserved unknown `@skill:` and `@subagent:` tokens as literal text instead of deleting them, kept `@image` file mentions inline in `display`, and stopped appending `<path added to context>` lines to `display` (while keeping `enriched` and image `FilePart` attachments intact).
- **`mew-ios/mew/SessionRailView.swift`**: added `.searchable(text:prompt:)` filtering across session title, session ID, folder name, and machine name with `ContentUnavailableView.search` when empty.
- **`mew-ios/mew/ChatView.swift`**:
  - Removed `.interactiveDismissDisabled()` from permission, ask-user, and goal sheets and enabled `.presentationBackgroundInteraction(.enabled(upThrough: .medium))` so users can dismiss or scroll the transcript behind medium sheets; tapping the status banner re-opens a dismissed prompt.
  - Upgraded `@` mention autocomplete to drill down into subdirectories (`@dir/` omits trailing space and fetches nested `DirListing`s on demand).
- **`mew-ios/mew/MessageItemView.swift`**: rendered inline monospaced red/green diffs in `ToolCallRow` for `edit` / `edit_str_replace` (`old_str`/`new_str`) and `edit_hashline` (`patch`) instead of raw JSON.
- **`mew-ios/project.yml` & `mew-ios/mew/Info.plist`**: enabled landscape left/right orientations alongside portrait.

Verified `RUSTC_WRAPPER="" cargo test -p mew-agent mentions` (`13` passed, `0` failed) and `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`140` passed, `0` failed).

### 2026-11-25: Phase 3 — Shared `theme_manifest.json` codegen for iOS

- **`crates/mew-tui/src/bin/theme_codegen.rs` & `mew-ios/mew/ThemeGenerated.swift`**: extended `theme_codegen` (including `--check`) to generate `MewThemePalette` and `MewThemes` (`41` light/dark palettes from `crates/mew-tui/resources/theme_manifest.json`, defaulting to `codex-light` and `codex-dark`).
- **`PhoneSettings.swift`, `Theme.swift`, `RootView.swift`, `SettingsView.swift`**: added persisted `lightThemeId` and `darkThemeId` settings with fallback validation, injected `.environment(\.mewTheme, activeTheme)` and `.tint(activeTheme.textAccent)` from `RootView`, and added inline Light/Dark theme pickers plus color swatches in `SettingsView`.
- **`ChatView.swift`, `MessageItemView.swift`, `SessionRailView.swift`**: applied `theme.background` across the chat transcript, bottom scroll-edge fade gradient, and Chats list; wired `theme.userBubble`, `theme.toolBackground`/`theme.toolBorder`, and `theme.textAccent`/`theme.textSuccess`/`theme.textError` while keeping Liquid Glass for floating chrome.
- **Queued next (`mew-mobile-core` protocol slice)**: `list_skills` / `list_subagents` RPCs for `@skill:`/`@subagent:` autocomplete, `read_file` RPC for file viewing, and `FilePart` attachment upload/rendering.

Updated `PhoneSettingsTests.swift` and verified `RUSTC_WRAPPER="" cargo run -p mew-tui --bin theme_codegen -- --check` and `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`140` tests passed, `0` failures).

### 2026-11-25: Apply `mewTheme` across all iOS screens, lists, forms, and sheets

- **`Theme.swift`**: added `.mewThemedForm(_:)` and `.mewThemedPlainList(_:)` helpers (hiding `scrollContentBackground` and filling `theme.background`).
- **`SessionRailView.swift`**: added `.listRowBackground(Color.clear)` across `connectionNotice`, empty/search states, session rows, and the `"Show archived"` button so plain list rows no longer render solid black bands above `theme.background`; themed `ProjectPickerSheet`.
- **`SettingsView.swift`, `DaemonListView.swift`, `DaemonDetailsView.swift`, `DaemonManagementView.swift`, `DaemonSwitcherView.swift`**: applied `.mewThemedForm(theme)` and `.listRowBackground(theme.card)` across all settings, machine management, pairing, and switcher forms.
- **`ReviewView.swift`, `ActivityView.swift`, `MessageItemView.swift`, `ChatView.swift`**: themed `ReviewView` / `FileReviewView`, `ActivityView` / `WorkerHistoryView` / `JobOutputView`, `ToolHistoryView`, `PermissionSheet`, `GoalProposalSheet`, `AskUserSheet`, and `FileBrowserSheet`.
- **Theme naming (`theme_codegen.rs`, `ThemeGenerated.swift`)**: mapped `codex-dark` / `codex-light` display names to `Argenteus Dark` / `Argenteus Light`.

Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`140` tests passed, `0` failures).

### 2026-11-25: Model pill provider icon and bottom-sheet thinking slider on iOS

- **`mew-ios/mew/ChatView.swift`**:
  - Added `ProviderIconView` mapping provider IDs to distinct SF Symbols, and updated `ChatBar.modelPickerLabel` to display the provider icon, short model name, active thinking variant (when non-`"none"`), and chevron.
  - Replaced the `Menu` picker with `ModelPickerSheet` (`.medium` / `.large` detents, themed with `mewTheme`) featuring a searchable model list with provider icons and context windows, plus a tactile discrete `ThinkingEffortSlider` card at the top (`Off` + `model.thinkingVariants`) with 1:1 drag/tap tracking, critically damped spring snapping, and selection haptics.

Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`140` tests passed, `0` failures).


### 2026-11-25: Compact iOS ChatView nav bar and animating 1-to-2-row ChatBar

- **`mew-ios/mew/ChatView.swift`**:
  - Removed the inline session title and `.principal` `DaemonSwitcherButton` from `ChatView` so the navigation bar keeps only the leading back control and trailing `Review changes` / `...` menu buttons, with a `"Switch machine"` action inside the `...` menu presenting `DaemonSwitcherView`.
  - Updated `ChatBar` to animate between a compact single-line capsule (`+`, `textField`, `sendOrCancelButton`) when unfocused, empty, and idle and the two-row composer (`textField` above `+`, scrollable chips, `sendOrCancelButton`) when `isExpanded` (`localFocus || !text.isEmpty || isBusy`), using a single preserved `TextField` identity and `Theme.Motion.value(.spring(response: 0.3, dampingFraction: 1.0), reduced: reduceMotion)` so keyboard focus stays intact.

Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`140` tests passed, `0` failures).


### 2026-11-25: Mobile-core mentions, file previews, model display names, and file uploads

- **`crates/mew-mobile-core/src/events.rs`, `crates/mew-mobile-core/src/state.rs`, `crates/mew-mobile-core/src/lib.rs`**:
  - Added `display_name: Option<String>` to `ModelSummary` and `state::ModelInfo`, populated from `ServerMessage::ModelList`.
  - Exposed `list_mention_candidates` (`ClientMessage::ListMentionCandidates` -> `CoreEvent::MentionCandidates`), `read_file_preview` (`ClientMessage::ReadFilePreview` with `scoped_errors: true` -> `CoreEvent::FilePreviewLoaded` / `CoreEvent::FilePreviewFailed`), and `send_prompt_with_attachments` (`ClientMessage::Prompt { text, attachments }`, recording optimistic `PartKind::File` parts locally alongside `Part::Text`).
  - Added `PartKind::File`, `MessagePart.file_name`, `MessagePart.file_mime`, and `mew_message::Part::File` translation in `to_mobile_part` and `apply_provider_event`.
- **Bindings (`mew-ios/MewMobileCore`)**: rebuilt release device/simulator static libraries, regenerated `mew_mobile_core.swift`, and repackaged `mew_mobile_core.xcframework`.
- **iOS (`AppStore.swift`, `ChatView.swift`, `MessageItemView.swift`, `ConversationActivity.swift`, `mewTests/`)**:
  - Wired `listMentionCandidates()`, `readFilePreview(sessionId:path:)`, and `sendPrompt(_:attachments:)` into `AppStore`.
  - Added `@skill:<name>` and `@subagent:<name>` autocomplete candidates to `ChatBar`, switched `ModelPickerSheet` and `ChatBar` model labels to prefer `displayName`, turned `FileBrowserSheet` file taps into a themed `FilePreviewSheet` (keeping an inline `+` button to insert `@path`), changed `+` in `ChatBar` into a menu with workspace files / `PhotosPicker` / `.fileImporter` (10 MB per-file cap, data-URL encoding, removable attachment chips, attachment-only send support), and rendered `.file` parts in `MessageItemView`.

Verified `RUSTC_WRAPPER="" cargo test -p mew-mobile-core` (`82` tests passed, `0` failures), `RUSTC_WRAPPER="" cargo clippy -p mew-mobile-core --all-targets -- -D warnings` (clean), and `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`141` tests passed, `0` failures).


### 2026-11-25: Prevent iOS streaming indicator from flashing between turns

- **`mew-ios/mew/ChatView.swift` & `mew-ios/mew/MessageItemView.swift`**:
  - Updated `showsStreamingBubble` to `!store.streamingText.isEmpty` and removed the empty-text `MascotView(state: .thinking)` branch from `StreamingBubble`, so completed text parts followed by tool calls or another provider turn no longer mount and unmount an empty mascot bubble in the transcript.
  - Updated `liveStatusText` and `liveMascotState` to stay steadily mounted (`"Working…"` / `.working`) for the full duration of `store.isStreaming` instead of disappearing while text deltas arrive.

Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`141` tests passed, `0` failures).


### 2026-11-25: Bundle LobeHub provider SVGs and simplify lower iOS ChatBar

- **`mew-ios/mew/Assets.xcassets/` & `mew-ios/mew.xcodeproj/project.pbxproj`**:
  - Copied the 7 LobeHub monochrome provider SVGs (`alibabacloud`, `antigravity`, `codex`, `deepseek`, `kimi`, `opencode`, `zai`) from `mew-web-ui/src/assets/providers/` as vector template `.imageset`s (`preserves-vector-representation: true`, `template-rendering-intent: "template"`, explicit `24x24` / `#000000` fill) and registered `Assets.xcassets` in `mew.xcodeproj`.
- **`mew-ios/mew/ChatView.swift`**:
  - Updated `ProviderIconView` to render the bundled provider SVGs matching `mew-web-ui/src/components/provider-icon.tsx` (`antigravity`/`google`/`gemini`, `codex`/`openai`, `deepseek`, `kimi-for-coding`/`kimi`, `alibaba-token-plan`/`alibaba-token-plan-cn`, `opencode-zen`/`opencode-go`, `z-ai`/`zai`) with SF Symbol `cpu` fallback.
  - Removed all nested `.glassEffect(...)` styles from inner controls inside `ChatBar`, keeping liquid glass strictly on the outer composer container.
  - Replaced the horizontal chip `ScrollView` with a non-scrolling icon bar: `+` (`attachmentsButton`), `shield` (`permissionModeChip`), and `personaChip` on the left; a circular context `usageRing` (`Menu` showing `% context used`, cost, turns), `modelPickerChip` (`ProviderIconView` with a compact bottom-right speedometer badge `gauge.with.dots.needle.bottom.*` when thinking is active), and `sendOrCancelButton` on the right.

Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (`141` tests passed, `0` failures).

### 2026-11-25: Remember remote access across daemon restarts

The Electron/Web **Remote & Mobile** toggle now persists like auto-title settings. `RemoteAccessState` gained `auto_start` in `remote.json`, written by `RemoteAccessController::set_auto_start` when the client calls `SetRemoteAccess`. The daemon restores the iroh listener on `run`/`run_tcp` startup, while a new `stop` method ends the live listener on shutdown without clearing the remembered choice. `enabled` still means a listener is actually running, so pairing and authorization keep their existing live-state checks.

Updated the setting's description and added a Desktop App docs note. Tests cover the store roundtrip (shutdown does not clear `auto_start`), restore with a recording controller, and the request flow toggling the preference on and off.

Verified `rustfmt --check`, `cargo test -p mew-daemon --features iroh --lib` (148 passed, 1 ignored), `cargo test -p mew-daemon --features iroh --test iroh` (3 passed), `cargo clippy -p mew-daemon --features iroh --all-targets --no-deps -- -D warnings`, `cargo check -p mew --features iroh`, `pnpm --filter mew-web-ui test` (51 files, 418 passed), and `pnpm --filter mew-web-ui exec tsc --noEmit`.

### 2026-11-25: Render file directives in the iOS app

The iOS chat left `:file[label]{path="..."}` directives as raw text because `MarkdownView` had no island renderer. `FileDirective` now rewrites them into SwiftStreamingMarkdown citation links with a mew-specific marker and coder, and the mew render configs opt into that citation format so they render as inline pills. Committed messages and the streaming bubble both use the rewrite. Tapping a pill overrides `openURL` for the custom scheme and opens the existing `FilePreviewSheet`; other links still use the system action. Straight and typographic quotes are both accepted.

Added XCTests for directive parsing, URL roundtripping, malformed directives, and an actual inline attachment produced by the markdown renderer.

Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -derivedDataPath /tmp/mew-sim-dd test` (144 tests passed, 0 failures).

### 2026-11-25: Fold a whole iOS turn into one work row

- **`mew-ios/mew/ConversationActivity.swift`**:
  - `ConversationItem.grouped` now closes a turn only at a real boundary (`ConversationItem.startsTurn`: a prompt with renderable content, an error, or a compaction part). Tool results reach the phone as user messages whose parts the mirror drops, so they used to split the work fold once per provider round; they now stay inside the turn that produced them. A multi-round turn therefore renders as one work row plus its answer instead of one row per round.
  - `ToolActivity.workSummary` describes a folded turn by tool activity (`Edited 1 file and ran 2 commands`) instead of `N thoughts · N tool calls`, which carried no information once rounds were folded.
- **`mew-ios/mewTests/`**: replaced `testInvisibleUserTurnsStillSeparateToolActivity` with `testToolResultCarriersStayInsideTheirTurn`, added `testMultiRoundTurnFoldsIntoOneWorkRowPlusItsAnswer` and `testFoldedTurnRendersAsOneRowUntilOpened` (ten rounds of work must render in a single collapsed row and expand when opened), and updated the error/prompt boundary test.
- **`docs/using-mew/ios-app.md`**: chat view bullets now describe the folded turn row.

Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' test` (145 tests passed, 0 failures).

### 2026-11-25: iOS thinking-effort speedometer

`ChatView` drew the thinking level as one of three fixed SF Symbols
(`gauge.with.dots.needle.bottom.*`), so the indicator could never sit between
levels. Added `mew-ios/mew/ThinkingGauge.swift`: a 240° dial with an arc, level
ticks, and a needle. The needle reads a fixed canonical effort order
(`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, `ultra`, matching the
catalog), so it is absolute rather than "stop 3 of 5", and sweeps with a
`response: 0.4, dampingFraction: 0.8` spring (no animation under Reduce Motion).
It renders in the chatbar badge at 13pt and as a 52pt dial inside the model
picker's thinking card. `thinkingGaugeSymbol` is gone.

A first pass rotated the needle from a different origin than the arc, leaving it
90° behind the fill. Rendering the dial to PNG through a temporary `ImageRenderer`
test caught it; the same harness confirmed the small badge reads at 13pt. The
temporary test was removed before the final run.

Also repaired `mew-ios/mew.xcodeproj/project.pbxproj` by hand: regenerating it with
`xcodegen` (which `docs/development/dev-mobile.md` says not to do) dropped the
`mewTests` target and the committed project state. Restored the hand-maintained
entries: the test target and scheme, `MascotView.swift`, `ThemeGenerated.swift`,
`Assets.xcassets`, the `Mascot` folder resource, the Lottie package, and the
font references matching the current `mew/Fonts` contents.

Added `mew-ios/mewTests/ThinkingGaugeTests.swift` for the scale mapping (monotonic,
one position per level, unknown levels read as engaged) and the dial's fit inside
its frame.

Verified `xcodebuild -project mew-ios/mew.xcodeproj -scheme mew -sdk iphonesimulator -destination 'platform=iOS Simulator,name=iPhone 17 Pro' test` (149 tests passed, 0 failures).

### 2026-11-25: iOS app icon

`Assets.xcassets/AppIcon.appiconset` had only the empty 1024 slot Xcode creates,
so the app installed with the blank default icon. Added `AppIcon.png`: the
in-app pixel mascot (`mew/Mascot/light-ink/neutral.png`, trimmed to its 18x14
glyph box) scaled 42x with nearest-neighbour resampling onto a 1024 gradient of
the theme background (`#26262c` to `#17171a`) over a faint `#00ffff` radial
glow, flattened to opaque 8-bit RGB. `Contents.json` now names the file for the
single universal 1024 slot, so iOS derives the dark and tinted appearance
variants itself.

Reproduce with:

```
magick -size 1024x1024 gradient:'#26262c'-'#17171a' base.png
magick -size 1024x1024 radial-gradient:white-black -colorspace gray -alpha off mask.png
magick -size 1024x1024 xc:'#00ffff' mask.png -alpha off \
  -compose CopyOpacity -composite -channel A -evaluate multiply 0.12 +channel glow.png
magick base.png glow.png -compose over -composite bg.png
magick mew/Mascot/light-ink/neutral.png -trim +repage -filter point -resize 756x588! cat.png
magick bg.png cat.png -gravity center -compose over -composite \
  -background '#1e1e21' -alpha remove -alpha off -depth 8 PNG24:AppIcon.png
```

`ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon` was already set in both
configurations, so no project change beyond the catalog entry was needed.

Verified the built bundle carries `Assets.car`, `AppIcon60x60@2x.png`, and
`CFBundleIcons.CFBundlePrimaryIcon.CFBundleIconName = AppIcon`; actool's
rendered 120px icon was inspected by eye, and the app installed on the
simulator. `xcodebuild ... test` still passes (149 tests, 0 failures).

### 2026-11-25: iOS app icon via an Icon Composer document

Replaced the flat `Assets.xcassets/AppIcon.appiconset` with a layered Icon
Composer document at `mew-ios/mew/AppIcon.icon`: `icon.json` with an
`automatic-gradient` fill from the theme background (`srgb:0.118,0.118,0.129`)
and one foreground layer (`Assets/foreground.png`, the 756x588 pixel cat with a
neutral shadow and specular). iOS 26 derives the light, dark, and tinted
appearances from that stack; the deployment target is already 26.0, so no legacy
icon set is needed.

Notes for the next change here:

- Icon Composer itself is GUI-only (Xcode 26.4 ships `Icon Composer.app` with
  private `IconComposerKit`/`IconComposerFoundation` frameworks and no CLI), so
  the document is hand-authored JSON. Keys come from the framework's parser
  strings: `fill` (`automatic-gradient`, `solid`), `groups[].layers[].image-name`,
  `shadow`, `specular`, `translucency` (`{enabled, value}`; `enabled: false`
  crashes actool, so omit the key to disable it), `supported-platforms` (optional).
- actool takes the document as an extra input next to the catalog. Reproduce the
  catalog compile outside Xcode with:

```
xcrun actool Assets.xcassets AppIcon.icon --compile out \
  --platform iphonesimulator --minimum-deployment-target 26.0 \
  --app-icon AppIcon --output-partial-info-plist out/partial.plist
```

- In the project, `AppIcon.icon` is a `folder.iconcomposer.icon` file reference in
  the `mew` group and a member of the Resources build phase; the build system
  feeds it to the catalog compile because the Asset Catalog Kit plug-in declares
  that UTI. `ASSETCATALOG_COMPILER_APPICON_NAME` stays `AppIcon`, and the name
  must match the document's basename.

Verified: the built bundle now carries three icon renditions in `Assets.car`
(`UIAppearanceAny`, `UIAppearanceDark`, and a monochrome `ISAppearanceTintable`)
instead of the single flat rendition the appiconset produced, the loose
`AppIcon60x60@2x.png` fallback matches the design, and `xcodebuild ... test`
passes (149 tests, 0 failures). The live Liquid Glass shading is applied by
CoreUI at display time, so it is not observable from the compiled catalog; a
home screen check on the simulator or device is the remaining confirmation.

### 2026-11-25: Mobile history pages stop shipping turn manifests

Opening a session on the phone was slow, and the cause was not tool output. A
`mew_message::Message` carries `assistant.manifest`, the whole token accounting
tree for its turn, and that tree dwarfs the message: on a real 550-message
session the newest 24 messages serialized to 1.58 MB with manifests and 25 KB
without (64x), and the whole session to 17.8 MB versus 598 KB (30x). Tool calls
and results were 1.5% and 0.3% of that session's bytes.

`SessionHistoryPage` is built by the daemon, so the fix is there:
`history_omits_manifests(client_kind)` is true for `ClientKind::Mobile` and
`ClientKind::Desktop`, and both page paths (`AttachSession`'s replay page and
`LoadSessionHistory`) run `drop_manifests` on the page before sending. The
connection remembers its client kind so later pages match the replay. The web UI
is the only client that renders the breakdown (`message-inspector.tsx`), so `Web`
keeps trees; the native desktop app has no `manifest` reader at all and the TUI
never showed segments, but `Tui` keeps them for now.

A protocol-level `include_manifests` flag on `AttachSession` and
`LoadSessionHistory` was written first and discarded: both variants are
constructed in 113 places across the workspace, so a field would have edited the
whole test fleet to express a client policy the daemon already knows.

`crates/mew-daemon/src/request_tests.rs::history_pages_omit_manifests_for_clients_without_an_inspector`
covers it: a 26-message session with manifests on every assistant message, then
Mobile, Desktop, Tui, and Web clients attached, asserting manifest presence on
both the attach page and an older page request. The 1.58 MB/25 KB figures were
measured against
`~/Library/Application Support/computer.mew.mew/sessions/01KXY2XBZ0Q536KMAX4JWSGCZB`.

Verified `cargo test -p mew-daemon --lib` (144 passed, 1 ignored),
`cargo test -p mew-mobile-core --lib` (82 passed), `cargo fmt`, and
`cargo clippy -p mew-daemon -p mew-mobile-core --all-targets -- -D warnings`.
Not verified end to end over iroh with the real app.

### 2026-11-25: History pages start at turn boundaries, and the phone pages wider

Backfilling a phone transcript was tap-heavy: on a measured 550-message session a
24-message page holds less than one turn (30.6 messages per turn), so the whole
session took ~22 page loads. It also re-labeled rows already on screen, because a
page boundary could fall inside a turn and the fold grew when the rest of the
turn arrived.

- `crates/mew-daemon/src/history.rs`: `Record` now carries `starts_turn`, computed
  during the session-log scan with the same rule clients fold by (a non-assistant
  message with something to render; tool results do not start turns).
  `HistorySnapshot::page_start` extends a page back to the turn's first message,
  bounded at 4x the requested size, and leaves the window alone when the
  transcript has no boundary inside that bound (synthetic histories without
  prompts, and the `history_page_reads_backwards_and_returns_a_cursor` fixtures).
  The byte cap can still cut a turn, which is noted at the break.
- `crates/mew-protocol`: `MOBILE_HISTORY_PAGE_LIMIT` (80). The phone folds a turn
  into one row, so 24 messages never filled a screen. `history_page_limit` in the
  daemon picks it for `ClientKind::Mobile` on both the attach replay and
  `LoadSessionHistory`; the mobile core requests it for older pages.
- `mew-ios/mew/AppStore.swift`: on `sessionReloaded` the app prefills one older
  page, so the first scroll back does not hit the daemon.

The idea of skipping intermediate steps in historical pages and fetching them on
expand was measured and deferred: after manifests are stripped, work parts are
73% of the bytes (410 KB of 559 KB) but a page is only 25 KB, so the remaining
cost is tap count, not transfer. Skipping parts would also need the fold's label
logic to move server-side or a compact projection to keep a single labeler.

Tests: `history_pages_start_at_a_turn_boundary` (a 24-message window over
5-message turns returns 25 messages starting at the prompt) and
`mobile_history_pages_use_the_larger_page_limit` (Mobile 80, Web 25 on a
100-message session). iOS tests updated for the open-time prefetch.

Verified `cargo test -p mew-daemon --lib` (146 passed, 1 ignored),
`cargo test -p mew-daemon --tests`, `cargo test -p mew-mobile-core --lib`
(82 passed), clippy with `-D warnings`, and `xcodebuild ... test` (149 tests).

### 2026-11-25: iOS backfills history when the reader pulls up

The transcript only loaded older history from the **Load older messages**
button. Pulling up to the top of what was loaded now requests the next page
by itself.

- `mew-ios/mew/ChatView.swift`: `HistoryAutoLoad` is a small, testable state
  machine over "distance from the top of the content". It reports that a page
  should load when the reader moves up inside a 320pt trigger zone, then stays
  disarmed until they leave the zone, so one flick cannot page a whole session.
  `rearm()` runs when the store refuses a request, so a transient disconnect
  does not leave backfill dead. Scroll position is held by the existing
  `historyAnchor` path, now shared with the button through
  `loadOlderHistory(anchoredAt:)`.
- The trigger reads `ScrollGeometry.contentOffset.y + contentInsets.top` via
  `onScrollGeometryChange`, so "top" is measured in the units UIKit reports
  regardless of safe-area insets, and rubber-banding above the top counts as
  pulling up.

Tests: `mew-ios/mewTests/HistoryAutoLoadTests.swift` covers the first pull, one
pull loading one page, re-arming after leaving the zone, downward scrolling
never loading, no movement inside the zone, rubber-banding, and re-arming after
a refused request.

Verified `xcodebuild ... test` (156 tests, 0 failures).

### 2026-11-25: `web_search` exists now, with a web-client toggle; subagent `tag!ALL_MCP` expands

Agents reported web search was unavailable. It was never built: `mew-tools` had
only `web_fetch`, while the built-in `code-reviewer` subagent allowlisted
`web_search`. The subagent runner resolves allowlist entries with a plain
registry lookup and dropped the unknown name silently, so the child was
promised a tool it never received. The same lookup meant `tag!ALL_MCP` in a
subagent `tools` list was a no-op; only the persona path expanded tags.

- `crates/mew-tools/src/tools/web_search.rs`: a `web_search` tool backed by
  Tavily (`POST /search`, bearer auth, `search_depth` pinned to `basic` so a
  call costs one credit). Inputs are `query`, optional `max_results` (clamped
  1-20), `time_range`, and the usual `description`. The key resolves through
  the standard chain under the `tavily` credential ref (`MEW_CRED_TAVILY`,
  keyring, `credentials.json`). `mew-tools` cannot depend on `mew-config`
  (cycle), so the key is resolved in `mew`'s setup and passed in.
- The tool is registered only when the daemon's toggle is on **and** a key
  resolves; otherwise the model never sees it. The toggle lives in
  `session_dir/web-search-settings.json` (default on), is broadcast on a
  `watch` channel, and reaches the builder through
  `AgentBuildParams.web_search_enabled`, so it applies to the next session
  built rather than to agents already running. `mew run` has no toggle and
  defaults to on.
- Wire: `DaemonSettings` gains `web_search: Option<WebSearchInfo { enabled,
  configured }>` and a new `SetWebSearchEnabled` request, authorized like
  `SetRemoteAccess` (control scope for remote peers). The web client exposes
  `setWebSearchEnabled`, and the web UI gets a **Web search** group under
  General with the toggle and a Ready/Missing key badge that explains how to
  supply the key. No key-entry field: no credential write path exists for any
  provider today, and adding one is a separate decision.
- `crates/mew-agent/src/runner.rs`: subagent allowlists now go through
  `expand_tool_tags` (made `pub(crate)`) before `child_tools`, and the expanded
  names feed `active_tool_names` too. A plain name that matches no registered
  tool logs a warning instead of vanishing.

Tests: tool schema/body/formatting/status mapping (8); registration gate in
`setup/agent.rs`; protocol roundtrip for the new request and field; daemon
read/set/observer-broadcast/restart-persistence/corrupt-file fallback and the
remote-scope rejection; runner tag expansion with an unknown name dropped; TS
client wire and `web_search` re-emission; 4 web UI tests. Rebuilt
`mew-web-client/dist` (`just build-js`), which the UI consumes.

Verified `cargo test` for `mew-tools`, `mew-protocol`, `mew-agent`
(`runner::tests`, 48), and `mew-daemon`; `cargo clippy --locked -D warnings`
on the touched crates; `just arch-check`; `tsc --noEmit` for both web packages;
`@mew/web-client` (70) and `mew-web-ui` (423) suites. Not run: `mew`'s
`setup::agent` tests and `mew-mobile-core`, whose test targets are currently
broken by the in-flight `scratch` workspace protocol change (missing `scratch`
field initializers), unrelated to this work.

### 2026-11-25: `web_search` gets exa, a provider picker, and `config.toml` settings

Second pass on the web-search work. `config.toml` `[web_search]` is now the
single source of truth and the ui writes it directly; the daemon-owned
`web-search-settings.json` is gone. keys still stay outside the ui under the
provider's credential ref, exactly like model keys.

- `crates/mew-tools/src/tools/web_search.rs`: a `SearchProvider` enum
  (`tavily` / `exa`) sits behind the one `web_search` tool. the exa backend
  uses `x-api-key`, `numResults`, `type: "auto"`, requested page text capped
  at 4000 chars per result, and `startPublishedDate` derived from
  `time_range`. request building, response parsing, and status mapping are
  pure per-provider functions with tests.
- `crates/mew-config/src/lib.rs`: `WebSearchConfig { enabled, provider,
  max_results }` with defaults (on, tavily, 5). `update_web_search_at` edits
  `[web_search]` with `toml_edit`, preserving comments and unrelated tables,
  and writes through the same atomic/symlink-safe helper as `save_state_to`.
  `toml_edit` was already in the lockfile via `toml`.
- daemon: `SessionManager` holds a `watch<WebSearchConfig>` seeded from
  `config.toml` at startup and replaced after each ui write; it reaches the
  builder via `AgentBuildParams`. `SetWebSearchSettings` takes optional
  `enabled` and `provider` fields so one ui action is one file write. the
  settings snapshot carries every provider with its key status, so the ui
  does not hardcode the list.
- web ui: the settings group has a provider radio row alongside the toggle,
  and a `WebSearchPill` in the composer mirrors the model pill. both report
  Ready/Missing per provider. changes are daemon-wide and apply to the next
  session built, which the popover states. `mew run` reads `[web_search]`
  directly.

Tests: per-provider request/parse/status mapping (11), config defaults plus
comment-preserving partial writes (5), protocol roundtrip for the new request
and snapshot, daemon read/write/broadcast/restart-seed/rejection, web-client
wire (70), web-ui settings and pill (428 total). rebuilt the web-client dist.

Verified `cargo check --locked` on all touched crates, the crate tests above,
`cargo clippy --locked -D warnings`, `just arch-check`, `tsc --noEmit` on both
web packages. Not runnable: `mew` and `mew-agent` test binaries, still blocked
by in-flight work (missing `scratch` initializers and an `execute_python_with_guard`
arity change); the production bins compile.

### 2026-11-25: `web_search` fails over to the other provider

Each call now tries an ordered chain instead of a single backend: the
configured provider first, then the other one when its credential resolves.
`WebSearch` holds `ProviderAuth { provider, api_key }` entries in that order;
`run_chain` is a small generic loop so failover is testable without network.
When every provider fails, the tool error names each provider's failure. The
result header says which provider answered (`via exa`). Failover is not
sticky: the next call starts from the configured provider again.

`mew`'s setup builds the chain from `config.toml` plus both credentials, so
the tool is registered when *either* provider has a key. The settings ui now
shows `Fallback: <id>` when the selected provider has no key but the other
does, and the provider row explains the failover. Bad input still fails
before any request is attempted.

Tests: chain order, first-success stop, all-failure reporting, and the
setup's credential-based chain construction. Verified `cargo test -p mew-tools
web_search` (14), `mew-web-ui` (429), `tsc --noEmit`, `cargo clippy --locked
-D warnings` on touched crates, and `just arch-check`.

### 2026-11-25: Finished tasks and jobs clear themselves on iOS

A fully checked-off **Tasks** panel and completed background jobs sat on screen
for the rest of the session: nothing ever removed them, because the daemon keeps
terminal jobs in its activity map and replays them, and the phone only ever
added to its lists.

- `mew-ios/mew/CompletedLinger.swift`: records when work was first seen
  finished and answers whether it is still inside a 20-second grace window, so
  finished work is visible long enough to notice and then gone. A restarted job
  or a checklist with new work drops out of the record and reappears at once.
- `mew-ios/mew/AppStore.swift`: `noteFinishedWork()` runs whenever jobs or todos
  arrive, marks terminal jobs (`state != "running"`, so failures and
  cancellations clear too) and fully-complete checklists, then prunes what has
  waited out the window. One `Task` waits the window and re-prunes, so no view
  runs its own clock, and it stops once nothing is waiting. Pruning on arrival
  also keeps a snapshot replaying the same finished job from resurrecting it.
  `now` is injectable so tests pin the clock.

Not changed: the daemon still retains terminal jobs in its activity map and
replays them to every client. The phone is clean now, but the TUI and web job
lists still accumulate; a `JobEnded` message symmetrical with `SubagentEnd`
would fix that at the source.

Tests: `CompletedLingerTests` covers the grace window, running work staying
visible, a restart resetting the window, per-job independence, and the
prune-scheduling predicate; two store tests cover a finished job and checklist
leaving after the window and a live checklist returning.

Verified `xcodebuild ... test` (164 tests, 0 failures).

### 2026-11-25: model size tiers (nano/micro/deci) are editable in the web ui

"model size config" means the router tiers: `[providers.<id>]` maps `nano`,
`micro`, and `deci` to `provider/model` ids that subagents pin and the
permission classifier uses. none of that was on the wire before.

- `crates/mew-config/src/lib.rs`: `RouterTiers` plus `update_router_tiers_at`,
  which edits `[providers.<id>]` with `toml_edit` through the same
  comment-preserving atomic writer as `[web_search]`. empty values remove the
  key, and tier values are validated as `provider/model` before writing.
- protocol: `RouterInfo`/`RouterTierInfo` on `DaemonSettings` and a
  `SetRouterTiers` request carrying all three values in one write. the daemon
  keeps a live `watch<RouterInfo>` seeded from `config.toml`, requires control
  scope for remote peers, and passes the tiers through `AgentBuildParams` to
  each session build. `build_session_agent` overrides the target provider's
  fields on its per-session `Config` clone, so the router and classifier see
  the new tiers without a restart.
- web ui: a "Model sizes" group with three model pickers sourced from
  `availableModels`, showing the router provider and "(unset)" for empty
  tiers. changes apply to new and resumed sessions, as the group says.

Tests: config writer (comment preservation, key removal, validation), protocol
roundtrip, daemon write/broadcast/restart-seed, client wire, and three ui
tests. Verified crate tests, `mew-web-ui` (432), both `tsc --noEmit`,
`cargo clippy --locked -D warnings`, `just arch-check`. `mew` and
`mew-mobile-core` test targets still have only the in-flight `scratch`
initializer errors; nothing new from this work.

### 2026-11-25: web search selection stays in settings; drop config-file copy

Removed the composer `WebSearchPill` and its test. provider selection lives
only in the Web search settings group, which already had the same picker. the
two `input-area` accommodations for the pill (the import/render and the extra
`setClient` mock export) went with it.

Also removed "Saved to [web_search] in config.toml." and the equivalent
"Saved to [providers] in config.toml" phrasing from the settings descriptions.
the actionable hints (which `MEW_CRED_*` to set, and what to put in config to
create a router provider when none exists) stay.

Verified `tsc --noEmit` and the web-ui suite (53 files, 429 tests).

### 2026-11-25: tell the agy boundary agent that search lives behind `call_mcp_tool`

an agy session reported it had no web search tool even though search was
configured and registered (`tools_registered: 40` versus 38 in older sessions).
the cause is the agy boundary: `launch.rs` starts a `mew-boundary` agent with
`tools: []` and all mew tools are put on MCP server `mew`, so the model only
sees the four bridge tools (`call_mcp_tool`, `list_resources`,
`read_resource`, `manage_task`). the full tool list is advertised by the MCP
`tools/list` handler, but agy lazy-loads those descriptions and the boundary
instruction named no specific tools, so the model concluded search was absent.

the boundary instruction now names `web_search` and `web_fetch`, says they are
not native tools here, and gives the exact `call_mcp_tool` shape
(`ServerName: "mew"`, `ToolName: "web_search"`, `{"query": "..."}`). the
existing byte-exact marker stays the last static line, so the test that
asserts only the system prompt follows it still passes; a new assertion covers
the search guidance.

Verified `cargo test -p mew-agy` (all suites), `rustfmt --check`, and
`cargo clippy --locked -D warnings`. takes effect for boundary agents written
at the next agy launch, so the current session needs a restart after rebuild.

### 2026-11-25: put the real MCP tool roster in the agy boundary context

the model still could not enumerate tools after the earlier instruction fix:
`list_resources` returns no resources (it lists MCP resources, not tools),
and agy exposes no tool-listing operation to the model. `call_mcp_tool` needs
a `ToolName`, so the model had no way to discover what to call.

`launch::prepare_with_tools` now writes the actual tool names from
`request.tools` into the boundary agent file as one `Available tools on \`mew\``
line, sorted and deduplicated, before the fixed marker. `prepare` stays a thin
wrapper for callers without a tool set, so model discovery and existing tests
are unchanged. `mcp::Tool::name()` exposes the alias the model must use.
the instruction also says plainly not to use `list_resources` for tool
discovery and that availability is decided by the call itself.

Tests: the roster is in context, deduplicated, and the system prompt still
follows the marker verbatim. Verified all `mew-agy` suites, `rustfmt --check`,
and `cargo clippy --locked -D warnings`. needs a rebuild and a new agy launch.


### 2026-11-26: Fix AGY MCP tool discovery, schema validation, and ACP conformance

- **`crates/mew-agy/src/launch.rs` & `crates/mew-agy/src/provider.rs`**:
  - Removed the unconditional hardcoded `web_search` / `web_fetch` claims from `AGENT_HEAD` and added `prepare_with_tool_aliases`, writing an explicit empty-tool notice when no tools are registered or listing each registered MCP tool (with `(alias for <original>)` when aliased) plus guidance for both `mcp_mew_<name>` and `call_mcp_tool`.
  - Marked all registered `mew` MCP tools `"eager": true` under `mcpServers.mew.tools` in `.agents/mcp_config.json` when tools are present so AGY exposes their full descriptions and schemas directly without relying on disk-based lazy schema reads.
- **`crates/mew-agy/src/mcp.rs`**:
  - Exposed `Tool::original_name`, defaulted omitted or `null` `params.arguments` on `tools/call` to `{}` per MCP spec, and included truncated `jsonschema` validation details in `-32602` `"invalid arguments: ..."` errors.
- **`crates/mew-agy/src/sandbox.rs` & `crates/mew-agy/src/session.rs`**:
  - Raised `SeatbeltBoundary`'s `mcp_config.json` read limit from 8 KiB to 64 KiB and allowed either `serverUrl` or `url`.
  - Accepted standard ACP `ToolCallUpdate.rawInput` alongside `args` in `tool_call_allowed`, and attached a JSON-RPC `"id"` to `session/close`.

Verified `RUSTC_WRAPPER="" cargo test --locked -p mew-agy` (outside sandbox: `115` passed across unit + 8 integration suites, `0` failed, `6` ignored requiring live binary/network), `RUSTC_WRAPPER="" cargo clippy --locked -p mew-agy --all-targets -- -D warnings`, and `RUSTC_WRAPPER="" cargo fmt -p mew-agy -- --check`.

### 2026-11-26: Lock root viewport overflow and overscroll in `mew-web-ui`

- **`mew-web-ui/src/index.css`**:
  - Locked `html`, `body`, and `#root` to `height: 100%` with `overflow: hidden` and `overscroll-behavior: none` on `html, body` so Chromium/Electron on macOS cannot rubber-band or scroll the root page past window boundaries horizontally or vertically.
  - Added `overscroll-behavior-x: none` and `overscroll-behavior-y: contain` to `.chat-scroll-container` to stop horizontal and boundary scroll chaining from the transcript pane.
- **`mew-web-ui/src/main.tsx`**:
  - Wrapped `HostStartupError` in an `h-full overflow-y-auto` container with `min-h-full` on `<main>` so startup errors stay scrollable in small windows when `#root` is viewport-locked.

Verified `pnpm --filter mew-web-ui test` (53 files, 429 passed), `pnpm --filter mew-web-ui build`, and `pnpm --filter @mew/electron test:unit` (33 passed, 1 skipped real-package test).

### 2026-11-26: Scoped read-only allowlist and anti-loop pagination for AGY spill files

- **`crates/mew-provider/src/lib.rs`, `crates/mew-provider-router/src/lib.rs`, `crates/mew/src/setup/antigravity.rs`**:
  - Added `Provider::allows_readonly_spill_path(session_id, path)` (default `false`) and forwarded it through `Router`, `Routed`, and `LocalAgyProvider`.
- **`crates/mew-agy/src/mcp.rs`, `crates/mew-agy/src/session.rs`, `crates/mew-agy/src/provider.rs`, `crates/mew-agy/src/launch.rs`**:
  - Captured validated `_meta["antigravity.google/root_conversation_id"]` on MCP `tools/call` alongside `Session::acp_session_id` so `AgyProvider::allows_readonly_spill_path` allows read-only access strictly to regular files matching `<app_data>/brain/<active_conv_id>/.system_generated/steps/<digits>/output.txt` (blocking symlinks, traversal, unrelated sessions, and non-step files).
  - Kept MCP `McpServer::resolve` / `bounded_tool_output` 1 MiB boundaries intact, while bounding `read` and `grep` MCP results targeting `.system_generated/steps/<digits>/output.txt` in `continuation()` to `<= 8_000` bytes with clean line-boundary truncation (including `offload_large_tool_output` head extraction and ultra-long single lines) and explicit `offset=<next>` guidance to stop AGY's recursive spill loop.
  - Updated `mew-boundary`'s `AGENT_HEAD` to direct truncated `read` retries back to workspace `offset`/`limit` reads and paginated reads or `grep` on spilled `output.txt` files.
- **`crates/mew-agent/src/workspace.rs`, `crates/mew-agent/src/tools.rs`, `crates/mew-agent/src/tests.rs`**:
  - Updated `Agent::ensure_workspace_path` so `read` and `grep` bypass `WorkspacePermissionRequest` only when `self.provider.allows_readonly_spill_path(self.session_id, tool_path).await` returns `true` (without mutating `workspace_allowances`), leaving `write`/`edit`/`glob` and other sessions blocked.

Verified `RUSTC_WRAPPER="" cargo test --locked -p mew-provider -p mew-provider-router` (22 passed), `RUSTC_WRAPPER="" cargo test --locked -p mew-agy` (outside sandbox: 117 passed, 0 failed, 6 ignored across unit and 8 integration suites including new spill-scope and pagination tests), `RUSTC_WRAPPER="" cargo clippy --locked -p mew-provider -p mew-provider-router -p mew-agy --all-targets -- -D warnings`, `RUSTC_WRAPPER="" cargo clippy --locked -p mew-agent -p mew --lib --bins -- -D warnings`, and `RUSTC_WRAPPER="" cargo fmt -p mew-provider -p mew-provider-router -p mew-agy -- --check`. `cargo test -p mew-agent` (including the new end-to-end test in `crates/mew-agent/src/tests.rs`) is currently blocked from compiling `(lib test)` by unrelated pre-existing worktree edits in `crates/mew-agent/src/python.rs` and `crates/mew-agent/src/runner.rs`.

### 2026-11-26: Add `argenteus-dim` and `jianghu-dim` dark themes

- **`crates/mew-tui/resources/theme_manifest.json` & `mew-web-ui/src/themes.json`**:
  - Added `argenteus-dim` (neutral charcoal `#2a2a2a` canvas, `#404040` card, `#383838` muted, `#313131` sidebar, `#f0f0f0` foreground) and `jianghu-dim` (lifted slate-jade `#242b2e` canvas, `#2d3539` card, `#2e373a` muted, `#2b3336` sidebar, `#e9e6df` foreground, `#7fbba6` jade primary) as brighter dark variants, along with Web UI metadata under category `mew`.
- **Generated assets (`just theme-codegen`)**:
  - Regenerated `mew-web-ui/src/generated-themes.css`, `crates/mew-tui/src/theme_generated.rs`, `crates/ratatui-mdstream/resources/theme.tmTheme`, and `mew-ios/mew/ThemeGenerated.swift` (`Argenteus Dim` / `Jianghu Dim`).
- **Tests (`crates/mew-tui/src/theme.rs`, `crates/mew-tui/tests/surfaces.rs`, `mew-web-ui/src/__tests__/theme.test.tsx`)**:
  - Added tests confirming `argenteus-dim` and `jianghu-dim` load as dark themes, have brighter backgrounds than `codex-dark` / `jianghu-dark`, keep distinct popover/user surfaces with >= 4.5 WCAG contrast, and appear in Web UI `THEMES`.

Verified `just theme-codegen-check`, `cargo test -p mew-tui --test surfaces dim_variants`, `cargo clippy -p mew-tui --lib -- -D warnings`, `pnpm --filter mew-web-ui test` (53 files, 430 passed), and `pnpm --filter mew-web-ui build`. `cargo test -p mew-tui` (lib/unit test target) is currently blocked from compiling by unrelated pre-existing worktree edits missing the `scratch` field on `ServerMessage::SessionReady` and `SessionInfo`.

### 2026-11-26: render markdown files as documents

the files workbench renders markdown with pierre words and document typography. a markdown file link that creates a files tab starts with its explorer closed; existing files tabs and files selected in the explorer retain their sidebar state. explorer visibility is saved with the files tab. verified all 436 web ui tests and a production ui build; the build reports dependency eval and large-chunk warnings. relative links and images in documents are not workspace-resolved.

### 2026-11-26: fix bridge production dependency

moved `serde_json` from development to regular dependencies because artifact manifest handling uses it in the bridge library. verified locked bridge library and binary checks and both artifact unit tests.

# 2026-11-26 — web composer mention picker

replaced the separate mention panels with one grouped, scrollable picker with
icons and a file attachment action. keyboard selection follows the visible
order, and attachment and persona actions preserve surrounding draft text.
verified the input-area tests (24 passed) and `pnpm --filter mew-web-ui build`.

### 2026-11-26: compact mention picker

reduced mention picker spacing and kept skill names visible while their
descriptions truncate. verified the input-area tests (24 passed).

### 2026-11-26: allow desktop browser binding with chrome advisory

desktop browser registration accepts the recognized agent-browser outdated
chrome cve advisory while continuing to reject unknown warnings and mismatched
targets. this does not establish that the bundled browser is free of security
issues. verified browser unit tests (20 passed, one ignored), electron tests
(36 passed, one packaged-app test skipped), and `cargo fmt --all -- --check`.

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
