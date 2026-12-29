#!/usr/bin/env python3
"""Comprehensive Mew test extension exercising Phase 1 and Phase 2 APIs."""

import collections
import concurrent.futures
import json
import sys
import threading

PANEL_ID = "inspector"
PANEL_TITLE = "Kitchen Sink"
PANEL_LINK = "[Open Kitchen Sink](mew://panel/kitchen-sink/inspector)"

write_lock = threading.Lock()
state_lock = threading.Lock()
rpc_cv = threading.Condition()

responses = {}
next_rpc_id = 1000
cached_group_id = None
notes = []
events = collections.deque(maxlen=50)


def send(obj):
    with write_lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()


def rpc(method, params=None):
    global next_rpc_id
    with rpc_cv:
        rid = next_rpc_id
        next_rpc_id += 1
    send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}})
    with rpc_cv:
        if not rpc_cv.wait_for(lambda: rid in responses, timeout=5.0):
            raise TimeoutError(f"host RPC '{method}' timed out")
        resp = responses.pop(rid)
    if "error" in resp and resp["error"] is not None:
        err = resp["error"]
        msg = err.get("message", str(err)) if isinstance(err, dict) else str(err)
        raise RuntimeError(f"host RPC '{method}' failed: {msg}")
    return resp.get("result")


def emit_panel_event(payload, session_id=None):
    params = {"panel_id": PANEL_ID, "payload": payload}
    if session_id:
        params["session_id"] = session_id
    try:
        rpc("ui/panel-event", params)
    except Exception:
        pass


def ensure_group(name="kitchen-sink"):
    global cached_group_id
    with state_lock:
        if cached_group_id:
            return cached_group_id
    resp = rpc("groups/create", {"name": name})
    gid = resp["group_id"]
    with state_lock:
        cached_group_id = gid
    return gid


def spawn_worker(title="ks-worker", prompt=None, provider=None, model=None, parent_session_id=None, group_name=None):
    gid = ensure_group(group_name or "kitchen-sink")
    params = {"group_id": gid, "title": title or "ks-worker"}
    if parent_session_id:
        params["parent_session_id"] = parent_session_id
    if provider:
        params["provider"] = provider
    if model:
        params["model"] = model
    sess_resp = rpc("sessions/create", params)
    worker_id = sess_resp["session_id"]
    turn_id = None
    if prompt:
        turn_resp = rpc("sessions/prompt", {"session_id": worker_id, "text": prompt})
        turn_id = turn_resp.get("turn_id")
    payload = {
        "kind": "worker_spawned",
        "group_id": gid,
        "session_id": worker_id,
        "turn_id": turn_id,
        "title": title or "ks-worker",
    }
    emit_panel_event(payload)
    return {
        "group_id": gid,
        "worker_session_id": worker_id,
        "turn_id": turn_id,
        "panel_link": PANEL_LINK,
    }


def add_note(text, session_id=None):
    with state_lock:
        note = {"id": len(notes) + 1, "text": text, "session_id": session_id}
        notes.append(note)
        snapshot = list(notes)
    emit_panel_event({"kind": "note_added", "note": note, "notes": snapshot})
    return note, snapshot


def handle_call_tool(req_id, params):
    name = params.get("name")
    tool_input = params.get("input") or {}
    ctx = params.get("context") or {}
    try:
        if name == "ks_ping":
            payload = {"kind": "ping", "input": tool_input, "context": ctx}
            emit_panel_event(payload)
            result = {
                "ok": True,
                "echo": tool_input,
                "context": ctx,
                "panel_link": PANEL_LINK,
            }
        elif name == "ks_spawn_worker":
            result = spawn_worker(
                title=tool_input.get("title"),
                prompt=tool_input.get("prompt"),
                provider=tool_input.get("provider"),
                model=tool_input.get("model"),
                parent_session_id=ctx.get("session_id"),
                group_name=tool_input.get("group_name"),
            )
        else:
            result = {"error": f"unknown tool: {name}"}
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(result)})
    except Exception as exc:
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps({"error": str(exc)})})


def handle_slash_command(req_id, params):
    args = (params.get("args") or "").strip()
    session_id = params.get("session_id")
    try:
        if not args or args == "open":
            rpc(
                "ui/open-panel",
                {
                    "panel_id": PANEL_ID,
                    "session_id": session_id,
                    "title": PANEL_TITLE,
                },
            )
            out = f"Opened {PANEL_LINK}"
        elif args.startswith("ping"):
            text = args[4:].strip() or "hello"
            emit_panel_event({"kind": "ping", "text": text, "session_id": session_id})
            out = f"pong: {text}"
        elif args == "sessions":
            sessions = (rpc("sessions/list") or {}).get("sessions", [])
            if not sessions:
                out = "No sessions found."
            else:
                lines = [
                    f"- {s.get('session_id')} ({s.get('title') or 'untitled'}) [{s.get('state')}]"
                    for s in sessions
                ]
                out = "\n".join(lines)
        else:
            out = f"Usage: /ks [open | ping <text> | sessions] — {PANEL_LINK}"
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(out)})
    except Exception as exc:
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(f"error: {exc}")})


def handle_panel_action(req_id, params):
    payload = params.get("payload") or {}
    session_id = params.get("session_id")
    op = payload.get("op")
    try:
        if op == "get_state":
            sessions = (rpc("sessions/list") or {}).get("sessions", [])
            with state_lock:
                res = {"ok": True, "sessions": sessions, "notes": list(notes), "events": list(events)}
        elif op == "add_note":
            text = str(payload.get("text") or "").strip()
            if not text:
                raise ValueError("note text is empty")
            note, snapshot = add_note(text, session_id=session_id)
            res = {"ok": True, "note": note, "notes": snapshot}
        elif op == "spawn_worker":
            spawned = spawn_worker(
                title=payload.get("title"),
                prompt=payload.get("prompt"),
                provider=payload.get("provider"),
                model=payload.get("model"),
                parent_session_id=session_id,
            )
            res = {"ok": True, **spawned}
        elif op == "prompt_session":
            target = payload.get("session_id")
            text = str(payload.get("text") or "")
            if not target or not text:
                raise ValueError("session_id and text are required")
            turn_resp = rpc("sessions/prompt", {"session_id": target, "text": text})
            res = {"ok": True, "turn_id": turn_resp.get("turn_id")}
        elif op == "delete_session":
            target = payload.get("session_id")
            if not target:
                raise ValueError("session_id is required")
            rpc("sessions/delete", {"session_id": target})
            res = {"ok": True}
        else:
            res = {"ok": False, "error": f"unknown panel op: {op}"}
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(res)})
    except Exception as exc:
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps({"ok": False, "error": str(exc)})})


def handle_hook_passthrough(req_id, method, params):
    p = params or {}
    if method == "on-system-prompt":
        res = p.get("system", "")
    elif method == "on-user-input":
        res = p.get("input", "")
    elif method == "on-chat-message":
        res = p.get("message", {})
    elif method == "on-chat-params":
        res = p.get("params", {})
    elif method == "on-chat-headers":
        res = p.get("headers", {})
    elif method == "on-shell-env":
        res = p.get("env", {})
    elif method == "on-tool-execute-before":
        res = {"outcome": "proceed", "input": p.get("input", {})}
    elif method == "on-tool-execute-after":
        res = p.get("output", {})
    elif method == "on-permission-ask":
        res = {"outcome": "proceed", "decision": p.get("decision", "prompt")}
    else:
        res = "ok"
    send({"jsonrpc": "2.0", "id": req_id, "result": res})


def handle_lifecycle_event(event):
    with state_lock:
        events.append(event)
    emit_panel_event({"kind": "lifecycle", "event": event})


def main():
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue

            if "method" not in msg and "id" in msg:
                with rpc_cv:
                    responses[msg["id"]] = msg
                    rpc_cv.notify_all()
                continue

            method = msg.get("method")
            req_id = msg.get("id")
            params = msg.get("params") or {}

            if method == "on-register-tools":
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": [
                            {
                                "name": "ks_ping",
                                "description": "Echo input + ToolCallMeta and push a ping event to the Kitchen Sink panel.",
                                "input_schema": {
                                    "type": "object",
                                    "properties": {"message": {"type": "string"}},
                                },
                            },
                            {
                                "name": "ks_spawn_worker",
                                "description": "Create a grouped worker session (inheriting permission mode) and optionally prompt it.",
                                "input_schema": {
                                    "type": "object",
                                    "properties": {
                                        "title": {"type": "string"},
                                        "prompt": {"type": "string"},
                                        "provider": {"type": "string"},
                                        "model": {"type": "string"},
                                        "group_name": {"type": "string"},
                                    },
                                },
                            },
                        ],
                    }
                )
            elif method == "on-register-slash-commands":
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": [
                            {
                                "name": "/ks",
                                "description": "Kitchen Sink test extension (open | ping <text> | sessions)",
                                "handler_id": "ks",
                            }
                        ],
                    }
                )
            elif method == "call-tool":
                pool.submit(handle_call_tool, req_id, params)
            elif method == "execute-slash-command":
                pool.submit(handle_slash_command, req_id, params)
            elif method == "panel-action":
                pool.submit(handle_panel_action, req_id, params)
            elif method == "on-event":
                pool.submit(handle_lifecycle_event, params)
            elif method == "shutdown":
                break
            elif req_id is not None:
                handle_hook_passthrough(req_id, method, params)


if __name__ == "__main__":
    main()
