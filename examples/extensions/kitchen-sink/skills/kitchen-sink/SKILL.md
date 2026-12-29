---
name: kitchen-sink
description: Inspect and exercise Mew's extension runtime, session RPCs, lifecycle events, and sandboxed HTML panels.
---

# Kitchen Sink extension

Available tools:
- `ks_ping`: echoes input and tool call context (`session_id`, `cwd`, `call_id`) and pushes a `ping` event to the inspector panel.
- `ks_spawn_worker`: creates or reuses a worker group, spawns a child daemon session (inheriting the caller's permission mode by default, or accepting `provider`/`model`), optionally sends an initial prompt, and returns a clickable panel link.

Slash command:
- `/ks` or `/ks open`: opens the Kitchen Sink right-rail panel.
- `/ks ping <text>`: emits a ping event to the panel.
- `/ks sessions`: lists daemon sessions known to the extension.

When linking the user to the panel, emit:
`[Open Kitchen Sink](mew://panel/kitchen-sink/inspector)`
