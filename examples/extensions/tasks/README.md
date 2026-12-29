# Project Tasks Extension

Project-scoped task board shared across every Mew session in the same workspace directory.

Unlike per-session todos, tasks are keyed by `sha256(realpath(cwd))[:16]` and persisted atomically under `$MEW_STORAGE_DIR/projects/<key>/tasks.json`.

## Provides

- **Tools**: `project_task_list`, `project_task_add`, `project_task_update`, `project_task_delete`
- **Slash command**: `/tasks`, `/tasks list`, `/tasks add <title>`, `/tasks open`
- **Panel**: `tasks/board` (`ui/index.html`) with lined SVG icon (`ui/icon.svg`) and `color = "emerald"`

## Install locally

```sh
mkdir -p .mew/extensions
cp -R examples/extensions/tasks .mew/extensions/tasks
mew ext approve --yes tasks
```
