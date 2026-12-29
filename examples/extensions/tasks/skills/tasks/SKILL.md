---
name: tasks
description: Manage persistent project-scoped tasks shared across all sessions in the current workspace.
---

Use the `project_task_*` tools when the user asks to track, update, or review tasks across sessions for this project:

- `project_task_list` — list tasks (optionally filtered by `todo`, `doing`, or `done`).
- `project_task_add` — create a task with `title`, optional `notes`, and `priority` (`low`, `med`, `high`).
- `project_task_update` — update status, priority, title, or notes by task `id` or numeric `#num`.
- `project_task_delete` — remove a task by `id` or numeric `#num`.

When replying with a link to the board, use `[Open Tasks](mew://panel/tasks/board)`.
