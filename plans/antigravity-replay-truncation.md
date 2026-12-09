# plan: prevent antigravity replay from losing the latest request

status: investigation complete; implementation not started.

## outcome

ensure antigravity receives the latest user request intact when mew must replay history. compact before sending an unsafe replay; if it cannot fit, return a visible error before starting model work. do not silently truncate history or retry side-effecting model work.

## incident evidence

mew session: `sess_01M8CS81PTEN91N0HVW03PNZH6`.

read-only sources inspected:

- `/Users/natalie/.local/share/mew/sessions/sess_01M8CS81PTEN91N0HVW03PNZH6/session.jsonl`
- `/Users/natalie/.gemini/antigravity-cli/brain/7effa371-72d3-4c99-9cd3-3f61c3d949a4/.system_generated/logs/transcript_full.jsonl`
- `/Users/natalie/.gemini/antigravity-cli/brain/f1de7b26-2972-4f02-b5da-b4d389704206/.system_generated/logs/transcript_full.jsonl`
- `/Users/natalie/.gemini/antigravity-cli/log/acp-server-20261126_151910-98571.log`
- `/Users/natalie/.gemini/antigravity-cli/annotations/f1de7b26-2972-4f02-b5da-b4d389704206.pbtxt`
- `/Users/natalie/.gemini/antigravity-cli/conversations/f1de7b26-2972-4f02-b5da-b4d389704206.db` (queried with sqlite `mode=ro`)

local times on 2026-11-26:

1. 14:51:06: assistant finishes the portrait-layout task (mew line 159).
2. 15:19:10: user asks `can you deploy on surge.sh?` (line 160).
3. 15:19:11: a different antigravity conversation starts with a full historical replay. its saved full user-input record does not contain that deployment request. it ends mid-string in the previous css edit, with `<truncated 6918 bytes>` and an explicit truncation notice. there are 192,001 bytes before the marker, including its preceding newline. the entire saved content is 192,158 bytes. the user-request wrapper and replay json are not closed.
4. 15:19:16–15:19:33: fresh css reads, syntax checks, artifact publication and a differently worded portrait-layout summary are persisted in mew (lines 162–173) and correspond to fresh model/tool steps in the antigravity log. this rules out a frontend-only duplicate-message explanation.
5. 15:19:52: user asks `how about on surge.sh` (line 174). the same antigravity conversation records that short request intact and then attempts deployment. the turn eventually ends with a quota notice.

contrast: the preceding antigravity conversation began with a complete replay/user-input record of 186,262 bytes, including the latest portrait request and closing wrappers.

additional evidence that distinguishes receipt from planner-context preparation:

- acp log lines 85–98 record `session/new`, `session/set_model` and `session/prompt`, with one text item and one media item. this process started directly with a new session; it did not first issue `session/resume`.
- acp log line 103 publishes the title `Star Harrier Ages Surge Deploy` before the first planner response. some antigravity path therefore saw the deployment intent.
- durable database `steps`, row `idx=0`, contains complete 198,254-byte replay text in protobuf fields `(19,2)` and `(19,3,1)`. both include the deployment request at the end and no truncation marker. this establishes that mew delivered it to antigravity; the request was not lost in mew history selection or transport.
- database `gen_metadata`, row `idx=11`, contains a 192,023-byte text field at `(1,2,3)`, starting with `<USER_REQUEST>` and the replay prefix, ending with `<truncated 6918 bytes>` inside the old css edit, and missing the deployment request. this is corroboration in saved generation-context data, beyond the text transcript. these field paths were decoded structurally from protobuf wire data without a named schema, so do not claim an exact internal type or wire transmission stage from the paths alone.
- the compact transcript additionally marks its own content as truncated; it must not be used alone to infer model-input loss. the generation-context comparison is the stronger evidence.


installed `agy --version` reports `1.5.18`. the installed executable contains the exact truncation-notice string. daemon stderr/stdout point to `/dev/null`, so no continuity-mismatch or resume-fallback trace was available there. the installed daemon binary was modified at 14:04, before the incident; exact correspondence to current dirty source is not proven by timestamps.

## diagnosis and confidence

high confidence: the failed response is backend generation on the old task. mew delivered the complete latest request; antigravity saved a truncated replay in its transcript and generation-context representation, with that request absent.

strongly supported causal explanation: antigravity prompt/context preparation tail-truncated the approximately 198k replay around 192,000 bytes, leaving the old portrait task as the apparent latest task. the title path retained the new intent, consistent with full receipt followed by later planner-context truncation. current mew budgeting admits this replay because `MAX_REPLAY_TEXT` is 384 kib. its comment assumes a roughly 512 kib ceiling, an assumption contradicted by the saved representations in this incident.

remaining uncertainties:

- the saved full transcript and generation-context field are not an independently captured model wire request. a logging/debug-only truncation alternative is not fully eliminated, though the generation-context comparison and observed behavior strengthen the causal case. confirm the exact truncation stage and units with a harmless boundary probe before declaring a universal external limit.
- whether the external limit applies to combined user-input text, individual blocks, escaped text, or another rendered representation needs characterization. the failed replay also reattached a historical image.
- the new conversation proves a full replay occurred. the exact reason for losing continuity is unknown: history pruning, contract change, lost process state, or resume failure are possible. the 28-minute gap exceeds the current 10-minute idle timeout, but idle expiry alone is designed to preserve resumable continuity.

recommend a conservative replay-budget mitigation based on the observed truncation, while making semantic confirmation the first acceptance gate. if probing shows only logs were truncated and the model received the latest request intact, revisit full-replay task framing rather than claiming a budget change fixes the cause. do not widen this fix into continuity redesign without further evidence.

## existing owners and reusable machinery

- `crates/mew-agy/src/transcript.rs:13–20,250–268,348–363,425–453`: replay framing, 384 kib limit, prompt construction and size measurement.
- `crates/mew-agy/src/provider.rs:647–710,849–965`: delta/full budgets, pre-spawn checks, and resume-fallback replay construction.
- `crates/mew-agent/src/turn.rs:386–435,1127–1218`: existing pruning, replay-triggered compaction and visible over-limit errors, including unknown context windows.
- `crates/mew-agy/tests/provider.rs:625–674`: tests compare sizes against the configured limit, but do not establish that the configured limit is below the observed external ceiling.
- `crates/mew-agent/src/tests.rs`: existing replay-budget and latest-message-preservation tests.

## implementation steps

### 1. establish the external constraint without side effects

- use sanitized synthetic history with a unique newest-request sentinel. preserve the incident shape: historical tools, a completed assistant summary, and a short new request at the end.
- first characterize near 180k, 192k and 200k input sizes with tools disabled, no filesystem/deployment instructions, and isolated mew config/data/cache/session directories. use explicit opt-in for any live provider test and do not run it automatically in normal tests.
- compare the sent prompt, antigravity full recorded input and model sentinel response. test ascii and multibyte/escaped content; compare image-free input and the historical-image path if feasible.
- no live calls were made during this investigation. a quota notice was present in the affected session; if quota blocks probing, record that blocker and use a conservative budget rather than claiming an exact universal ceiling.

### 2. fix the budget at the provider boundary

- replace the unsupported 384 kib assumption with a conservative safety budget. propose 128 kib as the initial text cap, leaving substantial room below the observed 192,000-byte truncation boundary; this proposed cap is not yet live-verified. adjust only with boundary-test evidence.
- keep one text-limit source of truth in `transcript.rs`. keep the independent acp frame/attachment limit.
- account for text/resource blocks that contribute to the actual external input, plus required framing/escaping headroom. verify the no-attachment fast path and attachment path enforce the same safety contract.
- apply the same bound to ordinary full replay, ordinary delta, abandon delta, auxiliary requests and full-replay fallback after resume failure. a delta that fits must not authorize an unsafe full fallback.
- reuse agent pruning/compaction to reduce history before replay. preserve the latest request and tool-call/result pairing; if the latest request or required tail cannot fit, emit the existing visible error before spawning/sending.
- remove the inaccurate 512 kib comment and update directly affected tests/comments. do not add a new configuration knob or parallel compaction implementation.
- do not solve this by blindly splitting text blocks, moving the newest message to the front, or clipping json: those approaches can lose historical meaning and may still hit an aggregate external limit.

### 3. add behavioral regression coverage before implementing the fix

- add a regression with a sanitized 198,254-byte replay and a short newest-request sentinel matching the incident shape, which current 384 kib budgeting accepts. assert the provider reports it unsafe under the conservative budget and direct streaming refuses it before process spawn.
- add an agent/provider integration regression proving replay-triggered compaction retains the newest request and sends a complete, within-budget payload, or returns a visible error without a provider call when it cannot fit. cover unknown model context size.
- retain small follow-up delta reuse. test a small delta with oversized full fallback: fallback must never send the unsafe replay.
- cover below/at/above the chosen limit, multibyte text, escaping and user text resources/attachments. preserve existing tool handoff and image behavior.
- keep the opt-in live task-switch/boundary check separate from deterministic unit tests. do not assert a fake model semantically understood a request simply because it returned a canned answer.

### 4. verify and record

- run focused replay/transcript tests in `mew-agy`, then its package suite and relevant `mew-agent` replay/compaction tests with temporary state directories.
- run formatting and focused clippy on changed crates when practical.
- inspect the final diff; preserve all pre-existing edits.
- run the harmless opt-in live reproduction when quota permits. success means the latest-request sentinel survives the external boundary and no truncation marker appears, not merely that local serialization includes it.
- append a dated verified entry to `CURRENT.md` after implementation verification. do not overwrite its existing edits.

## out of scope

frontend rendering/deduplication, general acp notification routing hardening, continuity-cache redesign, artifact/deployment behavior, unrelated quota handling, and a second prompt-history format. separate work only if reproductions point there.

## workspace handling

`PLAN.md` already contains unrelated router-settings work and is dirty. leave it unchanged. implementation has not been authorized by this plan document; no source files or session/provider records were edited during investigation.
