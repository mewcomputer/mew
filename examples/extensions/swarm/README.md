# Swarm extension

Multi-agent swarm orchestration built on Mew's extension broker and sandboxed HTML panels:

- **Shared board**: append-only message log (`swarm_post`, `swarm_read`) with `@mention` routing.
- **Persistent or 1-shot workers**: persistent workers stay `idle` between mentions and queue mentions while `working`; `persistent: false` workers move to `done` and stay inspectable until explicitly killed.
- **Per-worker models**: pin `provider`/`model` at spawn (`swarm_add`) or switch mid-swarm (`swarm_model`).
- **Explicit coordinator wakeup**: the coordinator session wakes only on explicit `@coordinator` mentions.
- **Responsive panel**: compact stacked roster + board in narrow rails (`< 680px`), automatic two-column split in wider rails (`>= 680px`, up to 2/3 viewport).

## Try it locally

```sh
mkdir -p .mew/extensions
ln -s "$(pwd)/examples/extensions/swarm" .mew/extensions/swarm
mew ext approve swarm
```

Restart `mew daemon`, then run `/swarm` in chat or click **Swarm** in the right-rail launcher.
