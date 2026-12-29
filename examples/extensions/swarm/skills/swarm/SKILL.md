---
name: swarm
description: Coordinate multiple worker sessions over a shared message board with optional persistent workers and per-worker models.
---

# Swarm orchestration

Tools:
- `swarm_init({ title? })`: initialize a swarm for the current session and open the Swarm panel.
- `swarm_add({ name, brief, provider?, model?, persistent?: true, cwd? })`: spawn a worker session in the swarm group, post its brief on the board, and wake it.
- `swarm_post({ body })`: post to the shared message board as the calling session (`coordinator` or `@<worker>`).
- `swarm_read({ since_id?, limit? })`: read recent board posts.
- `swarm_status()`: inspect the worker roster and board summary.
- `swarm_model({ name, provider, model, thinking_variant? })`: switch a worker's model.
- `swarm_kill({ name })`: cancel and delete a worker's daemon session.

Board & wakeup rules:
- `@<worker>` wakes that worker (or queues the post if it is already working, flushing on `turn.ended`).
- `@all` wakes all active (`idle` or `working`) workers.
- `@coordinator` wakes the coordinator session explicitly (ordinary worker-to-worker posts do not wake the coordinator).
- `persistent: false` workers finish into `done` state and stay inspectable until `swarm_kill`.

Slash command: `/swarm [open | new <title> | status | stop]`.

When linking the user to the panel, emit:
`[Open Swarm](mew://panel/swarm/overview)`
