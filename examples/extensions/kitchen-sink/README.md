# Kitchen Sink test extension

Exercises the full Phase 1 and Phase 2 extension surface:

- Dynamic tools: `ks_ping`, `ks_spawn_worker`
- Dynamic slash command: `/ks [open | ping <text> | sessions]`
- Host RPCs: `groups/create`, `sessions/list`, `sessions/create`, `sessions/prompt`, `sessions/delete`, `ui/panel-event`, `ui/open-panel`
- Lifecycle events: `session.created`, `session.deleted`, `turn.started`, `turn.ended`
- Declarative skill (`skills/kitchen-sink/SKILL.md`)
- Sandboxed HTML panel (`ui/index.html`, opened via `/ks`, the RightRail launcher, or `[Open Kitchen Sink](mew://panel/kitchen-sink/inspector)`)

## Try it locally

```sh
mkdir -p .mew/extensions
ln -s "$(pwd)/examples/extensions/kitchen-sink" .mew/extensions/kitchen-sink
mew ext approve kitchen-sink
```

Restart `mew daemon`, then run `/ks` in chat or click **Kitchen Sink** in the RightRail launcher.
