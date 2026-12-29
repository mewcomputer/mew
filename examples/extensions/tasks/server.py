#!/usr/bin/env python3
"""Project-scoped tasks daemon extension for Mew.

Stores tasks under `$MEW_STORAGE_DIR/projects/<sha256(realpath(cwd))[:16]>/tasks.json`
so every session operating in the same workspace shares one persistent board.
"""

import concurrent.futures
import hashlib
import json
import os
import sys
import threading
import time
import uuid

PANEL_ID = "board"
PANEL_LINK = "[Open Tasks](mew://panel/tasks/board)"
VALID_STATUSES = ("todo", "doing", "done")
VALID_PRIORITIES = ("low", "med", "high")
STATE_DIR = os.environ.get("MEW_STORAGE_DIR") or os.getcwd()
MAX_RESPONSES = 256

write_lock = threading.Lock()
state_lock = threading.Lock()
persist_lock = threading.Lock()
rpc_cv = threading.Condition()
responses = {}
next_rpc_id = 1000
executor = concurrent.futures.ThreadPoolExecutor(max_workers=4, thread_name_prefix="tasks")

# key -> {"project_path": str, "project_name": str, "tasks": list[dict], "next_id": int}
projects = {}


def log_err(msg):
    sys.stderr.write(f"[tasks] {msg}\n")
    sys.stderr.flush()


def send(obj):
    with write_lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()


def rpc(method, params=None, timeout=5.0):
    global next_rpc_id
    with rpc_cv:
        rid = next_rpc_id
        next_rpc_id += 1
    send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}})
    deadline = time.monotonic() + timeout
    with rpc_cv:
        while rid not in responses:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"host RPC '{method}' timed out")
            rpc_cv.wait(timeout=remaining)
        resp = responses.pop(rid)
    if "error" in resp and resp["error"] is not None:
        err = resp["error"]
        msg = err.get("message", str(err)) if isinstance(err, dict) else str(err)
        raise RuntimeError(f"host RPC '{method}' failed: {msg}")
    return resp.get("result")


def project_key_for_cwd(cwd):
    if not cwd or not isinstance(cwd, str):
        return "global", "", "Global"
    real = os.path.realpath(cwd)
    digest = hashlib.sha256(real.encode("utf-8")).hexdigest()[:16]
    name = os.path.basename(real.rstrip(os.sep)) or real
    return digest, real, name


def resolve_project(cwd=None, session_id=None):
    resolved_cwd = cwd
    if not resolved_cwd and session_id:
        try:
            res = rpc("sessions/get", {"session_id": session_id})
            sess = (res or {}).get("session") or {}
            resolved_cwd = sess.get("cwd")
        except Exception as exc:
            log_err(f"failed to resolve cwd for session {session_id}: {exc}")
    return project_key_for_cwd(resolved_cwd)


def project_storage_path(key):
    pdir = os.path.join(STATE_DIR, "projects", key)
    return pdir, os.path.join(pdir, "tasks.json")


def get_bucket_locked(key, project_path="", project_name=""):
    bucket = projects.get(key)
    if bucket is None:
        bucket = {
            "project_path": project_path,
            "project_name": project_name or ("Global" if key == "global" else key),
            "tasks": [],
            "next_id": 1,
        }
        projects[key] = bucket
    else:
        if project_path and not bucket["project_path"]:
            bucket["project_path"] = project_path
        if project_name and bucket["project_name"] in ("", key):
            bucket["project_name"] = project_name
    return bucket


def load_state():
    root = os.path.join(STATE_DIR, "projects")
    if not os.path.isdir(root):
        return
    try:
        for entry in os.listdir(root):
            path = os.path.join(root, entry, "tasks.json")
            if not os.path.isfile(path):
                continue
            with open(path, "r", encoding="utf-8") as f:
                data = json.load(f)
            tasks = data.get("tasks") or []
            next_id = int(data.get("next_id") or 1)
            for t in tasks:
                next_id = max(next_id, int(t.get("num", 0)) + 1)
            with state_lock:
                projects[entry] = {
                    "project_path": data.get("project_path", ""),
                    "project_name": data.get("project_name", entry),
                    "tasks": tasks,
                    "next_id": next_id,
                }
    except Exception as exc:
        log_err(f"failed to load project tasks: {exc}")


def persist_project(key):
    pdir, path = project_storage_path(key)
    with persist_lock:
        try:
            os.makedirs(pdir, exist_ok=True)
            with state_lock:
                bucket = get_bucket_locked(key)
                payload = {
                    "project_path": bucket["project_path"],
                    "project_name": bucket["project_name"],
                    "tasks": bucket["tasks"],
                    "next_id": bucket["next_id"],
                }
            tmp = path + ".tmp"
            with open(tmp, "w", encoding="utf-8") as f:
                json.dump(payload, f, indent=2)
            os.replace(tmp, path)
        except Exception as exc:
            log_err(f"failed to persist tasks for {key}: {exc}")


def snapshot_locked(key, project_path="", project_name=""):
    bucket = get_bucket_locked(key, project_path, project_name)
    return {
        "project_key": key,
        "project_path": bucket["project_path"],
        "project_name": bucket["project_name"],
        "tasks": [dict(t) for t in bucket["tasks"]],
    }


def push_panel_status(key, session_id=None):
    with state_lock:
        snap = snapshot_locked(key)
    doing = sum(1 for t in snap["tasks"] if t.get("status") == "doing")
    open_count = sum(1 for t in snap["tasks"] if t.get("status") in ("todo", "doing"))
    status_params = {
        "panel_id": PANEL_ID,
        "status": "running" if doing > 0 else "idle",
        "badge": str(open_count) if open_count > 0 else None,
    }
    if session_id:
        status_params["session_id"] = session_id
    try:
        rpc("ui/panel-status", status_params)
    except Exception as exc:
        log_err(f"failed to broadcast panel status: {exc}")


def broadcast_snapshot(key, session_id=None):
    with state_lock:
        snap = snapshot_locked(key)
    event_params = {
        "panel_id": PANEL_ID,
        "payload": {"kind": "snapshot", "state": snap},
    }
    if session_id:
        event_params["session_id"] = session_id
    try:
        rpc("ui/panel-event", event_params)
    except Exception as exc:
        log_err(f"failed to broadcast panel event: {exc}")
    push_panel_status(key, session_id=session_id)


def add_task(key, project_path, project_name, title, notes="", priority="med", session_id=None):
    title = (title or "").strip()
    if not title:
        raise ValueError("task title is required")
    prio = (priority or "med").strip().lower()
    if prio not in VALID_PRIORITIES:
        prio = "med"
    now = int(time.time())
    with state_lock:
        bucket = get_bucket_locked(key, project_path, project_name)
        num = bucket["next_id"]
        bucket["next_id"] = num + 1
        task = {
            "id": f"task_{uuid.uuid4().hex[:10]}",
            "num": num,
            "title": title,
            "notes": (notes or "").strip(),
            "status": "todo",
            "priority": prio,
            "created_at": now,
            "updated_at": now,
        }
        bucket["tasks"].append(task)
    persist_project(key)
    broadcast_snapshot(key, session_id=None)
    return task


def find_task_locked(tasks, task_id):
    needle = str(task_id or "").strip().lstrip("#")
    for t in tasks:
        if t["id"] == needle or str(t.get("num")) == needle:
            return t
    return None


def update_task(key, task_id, title=None, notes=None, status=None, priority=None):
    with state_lock:
        bucket = get_bucket_locked(key)
        task = find_task_locked(bucket["tasks"], task_id)
        if not task:
            raise ValueError(f"task '{task_id}' not found")
        if title is not None:
            cleaned = title.strip()
            if not cleaned:
                raise ValueError("task title cannot be empty")
            task["title"] = cleaned
        if notes is not None:
            task["notes"] = notes.strip()
        if status is not None:
            st = status.strip().lower()
            if st not in VALID_STATUSES:
                raise ValueError(f"invalid status '{status}' (expected todo, doing, or done)")
            task["status"] = st
        if priority is not None:
            pr = priority.strip().lower()
            if pr not in VALID_PRIORITIES:
                raise ValueError(f"invalid priority '{priority}' (expected low, med, or high)")
            task["priority"] = pr
        task["updated_at"] = int(time.time())
        updated = dict(task)
    persist_project(key)
    broadcast_snapshot(key, session_id=None)
    return updated


def delete_task(key, task_id):
    with state_lock:
        bucket = get_bucket_locked(key)
        task = find_task_locked(bucket["tasks"], task_id)
        if not task:
            raise ValueError(f"task '{task_id}' not found")
        bucket["tasks"].remove(task)
        deleted = dict(task)
    persist_project(key)
    broadcast_snapshot(key, session_id=None)
    return deleted


def clear_done_tasks(key):
    with state_lock:
        bucket = get_bucket_locked(key)
        before = len(bucket["tasks"])
        bucket["tasks"] = [t for t in bucket["tasks"] if t.get("status") != "done"]
        removed = before - len(bucket["tasks"])
    if removed:
        persist_project(key)
        broadcast_snapshot(key, session_id=None)
    return removed


def format_tasks_text(snap):
    tasks = snap["tasks"]
    if not tasks:
        return f"No tasks for {snap['project_name']}. {PANEL_LINK}"
    lines = [f"Tasks for **{snap['project_name']}** ({len(tasks)} total):"]
    for t in tasks:
        mark = "[x]" if t["status"] == "done" else ("[>]" if t["status"] == "doing" else "[ ]")
        lines.append(f"- {mark} #{t['num']} ({t['priority']}) {t['title']}")
    lines.append(PANEL_LINK)
    return "\n".join(lines)


TOOLS = [
    {
        "name": "project_task_list",
        "description": "List persistent tasks shared across all sessions for the current project workspace.",
        "input_schema": {
            "type": "object",
            "properties": {
                "status": {"type": "string", "enum": ["todo", "doing", "done"]},
            },
        },
    },
    {
        "name": "project_task_add",
        "description": "Add a persistent task to the current project workspace board.",
        "input_schema": {
            "type": "object",
            "properties": {
                "title": {"type": "string"},
                "notes": {"type": "string"},
                "priority": {"type": "string", "enum": ["low", "med", "high"]},
            },
            "required": ["title"],
        },
    },
    {
        "name": "project_task_update",
        "description": "Update a project task's title, notes, status (todo/doing/done), or priority (low/med/high).",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "Task id or numeric #num."},
                "title": {"type": "string"},
                "notes": {"type": "string"},
                "status": {"type": "string", "enum": ["todo", "doing", "done"]},
                "priority": {"type": "string", "enum": ["low", "med", "high"]},
            },
            "required": ["id"],
        },
    },
    {
        "name": "project_task_delete",
        "description": "Delete a project task by id or numeric #num.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "Task id or numeric #num."},
            },
            "required": ["id"],
        },
    },
]


def handle_call_tool(req_id, params):
    name = params.get("name")
    args = params.get("input") or {}
    ctx = params.get("context") or {}
    key, path, proj_name = resolve_project(cwd=ctx.get("cwd"), session_id=ctx.get("session_id"))
    try:
        if name == "project_task_list":
            with state_lock:
                snap = snapshot_locked(key, path, proj_name)
            st_filter = args.get("status")
            if st_filter:
                snap["tasks"] = [t for t in snap["tasks"] if t.get("status") == st_filter]
            res = {"ok": True, **snap}
        elif name == "project_task_add":
            task = add_task(
                key,
                path,
                proj_name,
                args.get("title", ""),
                notes=args.get("notes", ""),
                priority=args.get("priority", "med"),
                session_id=ctx.get("session_id"),
            )
            res = {"ok": True, "task": task, "panel_link": PANEL_LINK}
        elif name == "project_task_update":
            task = update_task(
                key,
                args.get("id", ""),
                title=args.get("title"),
                notes=args.get("notes"),
                status=args.get("status"),
                priority=args.get("priority"),
            )
            res = {"ok": True, "task": task}
        elif name == "project_task_delete":
            deleted = delete_task(key, args.get("id", ""))
            res = {"ok": True, "deleted": deleted}
        else:
            res = {"ok": False, "error": f"unknown tool '{name}'"}
    except Exception as exc:
        res = {"ok": False, "error": str(exc)}
    send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(res)})


def handle_slash_command(req_id, params):
    args = (params.get("args") or "").strip()
    session_id = params.get("session_id")
    # Prefer `sessions/get` cwd when session_id is present so scratch sessions
    # match `handle_panel_action` instead of falling back to the daemon's cwd.
    key, path, proj_name = resolve_project(
        cwd=None if session_id else params.get("cwd"),
        session_id=session_id,
    )
    try:
        if not args or args == "open":
            try:
                rpc("ui/open-panel", {"panel_id": PANEL_ID, "session_id": session_id, "title": "Tasks"})
            except Exception as exc:
                log_err(f"failed to open tasks panel: {exc}")
            with state_lock:
                snap = snapshot_locked(key, path, proj_name)
            out = format_tasks_text(snap)
        elif args == "list":
            with state_lock:
                snap = snapshot_locked(key, path, proj_name)
            out = format_tasks_text(snap)
        elif args.startswith("add "):
            title = args[4:].strip()
            task = add_task(key, path, proj_name, title, session_id=session_id)
            out = f"Added #{task['num']} {task['title']} to {proj_name}. {PANEL_LINK}"
        else:
            out = f"Usage: `/tasks`, `/tasks list`, `/tasks add <title>`, or `/tasks open`. {PANEL_LINK}"
    except Exception as exc:
        out = f"Tasks error: {exc}"
    send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(out)})


def handle_panel_action(req_id, params):
    session_id = params.get("session_id")
    payload = params.get("payload") or {}
    op = payload.get("op")
    key, path, proj_name = resolve_project(cwd=payload.get("cwd"), session_id=session_id)
    try:
        if op == "get_state":
            with state_lock:
                res = {"ok": True, **snapshot_locked(key, path, proj_name)}
            push_panel_status(key, session_id=session_id)
        elif op == "add":
            task = add_task(
                key,
                path,
                proj_name,
                payload.get("title", ""),
                notes=payload.get("notes", ""),
                priority=payload.get("priority", "med"),
                session_id=session_id,
            )
            with state_lock:
                res = {"ok": True, "task": task, **snapshot_locked(key, path, proj_name)}
        elif op in ("update", "move"):
            task = update_task(
                key,
                payload.get("id", ""),
                title=payload.get("title"),
                notes=payload.get("notes"),
                status=payload.get("status"),
                priority=payload.get("priority"),
            )
            with state_lock:
                res = {"ok": True, "task": task, **snapshot_locked(key, path, proj_name)}
        elif op == "delete":
            delete_task(key, payload.get("id", ""))
            with state_lock:
                res = {"ok": True, **snapshot_locked(key, path, proj_name)}
        elif op == "clear_done":
            removed = clear_done_tasks(key)
            with state_lock:
                res = {"ok": True, "removed": removed, **snapshot_locked(key, path, proj_name)}
        else:
            res = {"ok": False, "error": f"unknown op '{op}'"}
    except Exception as exc:
        res = {"ok": False, "error": str(exc)}
    send({"jsonrpc": "2.0", "id": req_id, "result": res})


def main():
    load_state()
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception:
            continue
        if "method" not in msg and "id" in msg:
            with rpc_cv:
                if len(responses) >= MAX_RESPONSES:
                    responses.pop(next(iter(responses)))
                responses[msg["id"]] = msg
                rpc_cv.notify_all()
            continue
        method = msg.get("method")
        req_id = msg.get("id")
        params = msg.get("params") or {}
        if method == "on-register-tools":
            send({"jsonrpc": "2.0", "id": req_id, "result": TOOLS})
        elif method == "on-register-slash-commands":
            send(
                {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": [
                        {
                            "name": "tasks",
                            "description": "Manage project-scoped tasks shared across sessions",
                            "handler_id": "tasks",
                        }
                    ],
                }
            )
        elif method == "call-tool":
            executor.submit(handle_call_tool, req_id, params)
        elif method == "execute-slash-command":
            executor.submit(handle_slash_command, req_id, params)
        elif method == "panel-action":
            executor.submit(handle_panel_action, req_id, params)
        elif method == "shutdown":
            break
        elif req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": "ok"})
    executor.shutdown(wait=False)


if __name__ == "__main__":
    main()
