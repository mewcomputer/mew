#!/usr/bin/env python3
"""Mew swarm extension: per-session shared board, persistent/ephemeral workers, per-worker models."""

import collections
import concurrent.futures
import json
import os
import re
import sys
import threading
import time
import uuid

PANEL_ID = "overview"
PANEL_TITLE = "Swarm"
PANEL_LINK = "[Open Swarm](mew://panel/swarm/overview)"
HANDLE_RE = re.compile(r"^[a-z0-9][a-z0-9_-]{0,23}$")
SAFE_DIR_RE = re.compile(r"^[a-zA-Z0-9_-]+$")
MENTION_RE = re.compile(r"@([a-zA-Z0-9_-]+)")
RESERVED_HANDLES = {"all", "coordinator", "user", "system"}
MAX_BOARD_IN_MEMORY = 500
MAX_RESPONSES = 256
MAX_WORKERS = 8

STATE_DIR = (
    os.environ.get("MEW_SWARM_STATE_DIR")
    or os.environ.get("MEW_STORAGE_DIR")
    or os.path.join(os.getcwd(), ".swarm-state")
)
EPHEMERAL_STATE = os.environ.get("MEW_SWARM_EPHEMERAL") == "1"

write_lock = threading.Lock()
state_lock = threading.Lock()
persist_lock = threading.Lock()
rpc_cv = threading.Condition()
responses = {}
timed_out_rpc_ids = collections.deque(maxlen=MAX_RESPONSES)
timed_out_rpc_set = set()
next_rpc_id = 1000

# Per-session swarm state:
# coord_id -> {"swarm": dict|None, "workers": dict, "board": deque, "next_post_id": int}
swarms = {}
worker_to_coordinator = {}


def log_err(msg):
    sys.stderr.write(f"[swarm] {msg}\n")
    sys.stderr.flush()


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
            if len(timed_out_rpc_ids) == MAX_RESPONSES:
                evicted = timed_out_rpc_ids.popleft()
                timed_out_rpc_set.discard(evicted)
            timed_out_rpc_ids.append(rid)
            timed_out_rpc_set.add(rid)
            raise TimeoutError(f"host RPC '{method}' timed out")
        resp = responses.pop(rid)
    if "error" in resp and resp["error"] is not None:
        err = resp["error"]
        msg = err.get("message", str(err)) if isinstance(err, dict) else str(err)
        raise RuntimeError(f"host RPC '{method}' failed: {msg}")
    return resp.get("result")


def safe_session_dirname(coord_id):
    if isinstance(coord_id, str) and SAFE_DIR_RE.match(coord_id):
        return coord_id
    return "default"


def session_state_paths(coord_id):
    sess_dir = os.path.join(STATE_DIR, "sessions", safe_session_dirname(coord_id))
    return (
        sess_dir,
        os.path.join(sess_dir, "state.json"),
        os.path.join(sess_dir, "board.jsonl"),
    )


def get_bucket_locked(coord_id):
    key = safe_session_dirname(coord_id)
    bucket = swarms.get(key)
    if bucket is None:
        bucket = {
            "swarm": None,
            "workers": {},
            "board": collections.deque(maxlen=MAX_BOARD_IN_MEMORY),
            "next_post_id": 1,
            "generation": 0,
        }
        swarms[key] = bucket
    return bucket


def resolve_coordinator(session_id):
    if not session_id:
        return "default"
    with state_lock:
        mapped = worker_to_coordinator.get(session_id)
    return mapped or safe_session_dirname(session_id)


def load_state():
    if EPHEMERAL_STATE:
        return
    sessions_root = os.path.join(STATE_DIR, "sessions")
    if not os.path.isdir(sessions_root):
        return
    try:
        for entry in os.listdir(sessions_root):
            if not SAFE_DIR_RE.match(entry):
                continue
            sess_dir = os.path.join(sessions_root, entry)
            if not os.path.isdir(sess_dir):
                continue
            state_path = os.path.join(sess_dir, "state.json")
            board_path = os.path.join(sess_dir, "board.jsonl")
            loaded_swarm = None
            loaded_workers = {}
            loaded_board = collections.deque(maxlen=MAX_BOARD_IN_MEMORY)
            next_id = 1
            if os.path.exists(state_path):
                with open(state_path, "r", encoding="utf-8") as f:
                    data = json.load(f)
                loaded_swarm = data.get("swarm")
                loaded_workers = data.get("workers") or {}
            if os.path.exists(board_path):
                with open(board_path, "r", encoding="utf-8") as f:
                    for line in f:
                        line = line.strip()
                        if line:
                            item = json.loads(line)
                            loaded_board.append(item)
                            next_id = max(next_id, int(item.get("id", 0)) + 1)
            with state_lock:
                swarms[entry] = {
                    "swarm": loaded_swarm,
                    "workers": loaded_workers,
                    "board": loaded_board,
                    "next_post_id": next_id,
                    "generation": 0,
                }
                for w in loaded_workers.values():
                    wsid = w.get("session_id")
                    if wsid and w.get("state") != "killed":
                        worker_to_coordinator[wsid] = entry
    except Exception as exc:
        log_err(f"failed to load state: {exc}")


def persist_state(coord_id, appended_post=None):
    if EPHEMERAL_STATE:
        return
    sess_dir, state_path, board_path = session_state_paths(coord_id)
    with persist_lock:
        try:
            os.makedirs(sess_dir, exist_ok=True)
            tmp = state_path + ".tmp"
            with state_lock:
                bucket = get_bucket_locked(coord_id)
                payload = {"swarm": bucket["swarm"], "workers": bucket["workers"]}
            with open(tmp, "w", encoding="utf-8") as f:
                json.dump(payload, f, indent=2)
            os.replace(tmp, state_path)
            if appended_post is not None:
                with open(board_path, "a", encoding="utf-8") as f:
                    f.write(json.dumps(appended_post) + "\n")
        except Exception as exc:
            log_err(f"failed to persist state for {coord_id}: {exc}")


def snapshot_locked(coord_id):
    bucket = get_bucket_locked(coord_id)
    return {
        "swarm": dict(bucket["swarm"]) if bucket["swarm"] else None,
        "workers": [dict(w) for w in bucket["workers"].values()],
        "board": list(bucket["board"])[-200:],
    }


def broadcast_snapshot(coord_id):
    with state_lock:
        snap = snapshot_locked(coord_id)
    working = sum(1 for w in snap["workers"] if w.get("state") == "working")
    params = {
        "panel_id": PANEL_ID,
        "payload": {"kind": "snapshot", "state": snap},
    }
    status_params = {
        "panel_id": PANEL_ID,
        "status": "running" if working > 0 else "idle",
        "badge": str(working) if working > 0 else None,
    }
    if coord_id and coord_id != "default":
        params["session_id"] = coord_id
        status_params["session_id"] = coord_id
    try:
        rpc("ui/panel-event", params)
    except Exception as exc:
        log_err(f"failed to broadcast snapshot for {coord_id}: {exc}")
    try:
        rpc("ui/panel-status", status_params)
    except Exception as exc:
        log_err(f"failed to broadcast panel status for {coord_id}: {exc}")


def parse_mentions(body):
    seen = []
    for match in MENTION_RE.finditer(body or ""):
        handle = match.group(1).lower()
        if handle not in seen:
            seen.append(handle)
    return seen


def ensure_swarm(coord_id, title=None, coordinator_session_id=None, reset=False):
    to_cleanup = []
    with state_lock:
        bucket = get_bucket_locked(coord_id)
        if bucket["swarm"] is not None and not reset:
            if coordinator_session_id and not bucket["swarm"].get("coordinator_session_id"):
                bucket["swarm"]["coordinator_session_id"] = coordinator_session_id
            return dict(bucket["swarm"])
        if reset:
            bucket["generation"] = bucket.get("generation", 0) + 1
            for name, w in bucket["workers"].items():
                wsid = w.get("session_id")
                if wsid and w.get("state") != "killed":
                    to_cleanup.append((name, wsid))
    for name, wsid in to_cleanup:
        try:
            rpc("sessions/cancel", {"session_id": wsid})
        except Exception as exc:
            log_err(f"failed to cancel old worker @{name} on reset: {exc}")
        try:
            rpc("sessions/delete", {"session_id": wsid})
        except Exception as exc:
            log_err(f"failed to delete old worker @{name} on reset: {exc}")
    grp_title = (title or "Swarm").strip() or "Swarm"
    grp = rpc("groups/create", {"name": grp_title})
    with state_lock:
        bucket = get_bucket_locked(coord_id)
        if reset:
            for w in bucket["workers"].values():
                wsid = w.get("session_id")
                if wsid:
                    worker_to_coordinator.pop(wsid, None)
            bucket["workers"] = {}
            bucket["board"] = collections.deque(maxlen=MAX_BOARD_IN_MEMORY)
            bucket["next_post_id"] = 1
        bucket["swarm"] = {
            "id": f"swarm_{uuid.uuid4().hex[:12]}",
            "title": grp_title,
            "group_id": grp["group_id"],
            "coordinator_session_id": coordinator_session_id,
            "created_at": int(time.time()),
        }
        created = dict(bucket["swarm"])
    if reset and not EPHEMERAL_STATE:
        _, _, board_path = session_state_paths(coord_id)
        try:
            if os.path.exists(board_path):
                os.remove(board_path)
        except OSError as exc:
            log_err(f"failed to remove old board on reset: {exc}")
    persist_state(coord_id)
    broadcast_snapshot(coord_id)
    return created


def append_post(coord_id, author, body, kind="post", explicit_mentions=None):
    mentions = explicit_mentions if explicit_mentions is not None else parse_mentions(body)
    with state_lock:
        bucket = get_bucket_locked(coord_id)
        post = {
            "id": bucket["next_post_id"],
            "ts": int(time.time()),
            "author": author,
            "kind": kind,
            "mentions": mentions,
            "body": body,
        }
        bucket["next_post_id"] += 1
        bucket["board"].append(post)
    persist_state(coord_id, appended_post=post)
    return post


def resolve_author(coord_id, session_id):
    if not session_id:
        return "user"
    with state_lock:
        bucket = get_bucket_locked(coord_id)
        for name, worker in bucket["workers"].items():
            if worker.get("session_id") == session_id:
                return name
        if bucket["swarm"] and bucket["swarm"].get("coordinator_session_id") == session_id:
            return "coordinator"
    return "coordinator"


def format_posts_for_prompt(posts):
    lines = []
    for p in posts:
        lines.append(f"[#{p['id']} @{p['author']}] {p['body']}")
    return "\n\n".join(lines)


def build_worker_wakeup_prompt(worker_name, posts, initial_brief=None):
    header = (
        f"You are swarm worker @{worker_name}.\n"
        "Use `swarm_post` to report findings or @mention another worker or @coordinator.\n"
        "Use `swarm_read` if you need earlier board context.\n"
    )
    if initial_brief:
        return f"{header}\nAssignment:\n{initial_brief}"
    return f"{header}\nNew board messages mentioning you:\n\n{format_posts_for_prompt(posts)}"


def wake_targets_for_post(coord_id, post):
    mentions = post.get("mentions") or []
    author = post.get("author")
    woken = []
    to_prompt = []
    wake_coordinator = False
    coordinator_sid = None

    with state_lock:
        bucket = get_bucket_locked(coord_id)
        workers = bucket["workers"]
        swarm = bucket["swarm"]
        if "all" in mentions:
            targets = [
                name
                for name, w in workers.items()
                if w.get("state") in ("idle", "working") and name != author
            ]
        else:
            targets = [m for m in mentions if m in workers and m != author]

        for name in targets:
            w = workers[name]
            if w["state"] == "killed" or w["state"] == "done":
                continue
            if w["state"] == "working":
                if post["id"] not in w["pending_post_ids"]:
                    w["pending_post_ids"].append(post["id"])
                continue
            w["state"] = "working"
            w["last_seen_post_id"] = max(w.get("last_seen_post_id", 0), post["id"])
            to_prompt.append((name, w["session_id"], [post]))
            woken.append(name)

        if "coordinator" in mentions and author != "coordinator":
            if swarm and swarm.get("coordinator_session_id"):
                wake_coordinator = True
                coordinator_sid = swarm["coordinator_session_id"]

    if to_prompt or wake_coordinator:
        persist_state(coord_id)
        broadcast_snapshot(coord_id)

    for name, sid, posts in to_prompt:
        try:
            rpc(
                "sessions/prompt",
                {"session_id": sid, "text": build_worker_wakeup_prompt(name, posts)},
            )
        except Exception as exc:
            with state_lock:
                workers = get_bucket_locked(coord_id)["workers"]
                if name in workers and workers[name]["state"] == "working":
                    workers[name]["state"] = "idle"
            log_err(f"failed to wake @{name}: {exc}")
            persist_state(coord_id)
            broadcast_snapshot(coord_id)

    if wake_coordinator and coordinator_sid:
        try:
            rpc(
                "sessions/prompt",
                {
                    "session_id": coordinator_sid,
                    "text": (
                        f"Swarm board update mentioning @coordinator:\n\n"
                        f"{format_posts_for_prompt([post])}"
                    ),
                },
            )
            woken.append("coordinator")
        except Exception as exc:
            log_err(f"failed to wake @coordinator: {exc}")

    return woken


def add_worker(coord_id, name, brief, provider=None, model=None, persistent=True, cwd=None, parent_session_id=None):
    handle = (name or "").strip().lstrip("@").lower()
    if not HANDLE_RE.match(handle) or handle in RESERVED_HANDLES:
        raise ValueError(
            f"invalid worker name '{name}'; use 1-24 chars of [a-z0-9_-] (reserved: {', '.join(sorted(RESERVED_HANDLES))})"
        )
    brief_text = (brief or "").strip()
    if not brief_text:
        raise ValueError("worker brief is required")

    # Reserve handle before RPCs so concurrent add_worker calls cannot race and leak sessions.
    with state_lock:
        bucket = get_bucket_locked(coord_id)
        workers = bucket["workers"]
        existing = workers.get(handle)
        if existing and existing.get("state") != "killed":
            raise ValueError(f"worker '@{handle}' already exists")
        spawn_gen = bucket.get("generation", 0)
        workers[handle] = {
            "name": handle,
            "session_id": "",
            "provider": provider or "",
            "model": model or "",
            "persistent": bool(persistent),
            "state": "spawning",
            "brief": brief_text,
            "last_seen_post_id": 0,
            "pending_post_ids": [],
        }

    try:
        sw = ensure_swarm(coord_id, coordinator_session_id=parent_session_id)
        create_params = {
            "group_id": sw["group_id"],
            "title": f"@{handle}",
        }
        if parent_session_id or sw.get("coordinator_session_id"):
            create_params["parent_session_id"] = parent_session_id or sw["coordinator_session_id"]
        if cwd:
            create_params["cwd"] = cwd
        if provider:
            create_params["provider"] = provider
        if model:
            create_params["model"] = model

        sess_resp = rpc("sessions/create", create_params)
        worker_sid = sess_resp["session_id"]
    except Exception:
        with state_lock:
            workers = get_bucket_locked(coord_id)["workers"]
            if workers.get(handle, {}).get("state") == "spawning":
                workers.pop(handle, None)
        raise

    # Abort cleanly if a concurrent reset incremented generation while sessions/create was in flight.
    with state_lock:
        stale = get_bucket_locked(coord_id).get("generation", 0) != spawn_gen
    if stale:
        try:
            rpc("sessions/delete", {"session_id": worker_sid})
        except Exception as exc:
            log_err(f"failed to clean up stale worker @{handle} ({worker_sid}) after reset: {exc}")
        raise RuntimeError("swarm was reset while spawning worker")

    # Record initial brief on the board before waking the worker.
    brief_post = append_post(
        coord_id,
        resolve_author(coord_id, parent_session_id) if parent_session_id else "user",
        f"@{handle} {brief_text}",
        kind="brief",
        explicit_mentions=[handle],
    )
    with state_lock:
        worker = {
            "name": handle,
            "session_id": worker_sid,
            "provider": provider or "",
            "model": model or "",
            "persistent": bool(persistent),
            "state": "working",
            "brief": brief_text,
            "last_seen_post_id": brief_post["id"],
            "pending_post_ids": [],
        }
        get_bucket_locked(coord_id)["workers"][handle] = worker
        worker_to_coordinator[worker_sid] = coord_id
    persist_state(coord_id)
    broadcast_snapshot(coord_id)

    prompt_text = build_worker_wakeup_prompt(handle, [brief_post], initial_brief=brief_text)
    try:
        turn_resp = rpc("sessions/prompt", {"session_id": worker_sid, "text": prompt_text})
    except Exception as exc:
        log_err(f"failed to send initial brief to @{handle}: {exc}")
        with state_lock:
            workers = get_bucket_locked(coord_id)["workers"]
            if handle in workers and workers[handle]["state"] == "working":
                workers[handle]["state"] = "idle" if workers[handle].get("persistent", True) else "done"
        persist_state(coord_id)
        broadcast_snapshot(coord_id)
        raise
    return {
        "worker": dict(worker),
        "turn_id": turn_resp.get("turn_id"),
        "post_id": brief_post["id"],
        "panel_link": PANEL_LINK,
    }


def switch_worker_model(coord_id, name, provider, model, thinking_variant=None):
    handle = (name or "").strip().lstrip("@").lower()
    with state_lock:
        w = get_bucket_locked(coord_id)["workers"].get(handle)
        if not w or w["state"] in ("killed", "spawning") or not w.get("session_id"):
            raise ValueError(f"active worker '@{handle}' not found")
        sid = w["session_id"]
    params = {"session_id": sid, "provider": provider, "model": model}
    if thinking_variant is not None:
        params["thinking_variant"] = thinking_variant
    rpc("sessions/set-model", params)
    with state_lock:
        workers = get_bucket_locked(coord_id)["workers"]
        if handle not in workers or workers[handle].get("session_id") != sid:
            raise ValueError(f"worker '@{handle}' was reset while switching model")
        workers[handle]["provider"] = provider
        workers[handle]["model"] = model
        updated = dict(workers[handle])
    append_post(coord_id, "system", f"@{handle} switched model to {provider}/{model}", kind="system", explicit_mentions=[])
    persist_state(coord_id)
    broadcast_snapshot(coord_id)
    return updated


def cancel_worker(coord_id, name):
    handle = (name or "").strip().lstrip("@").lower()
    with state_lock:
        w = get_bucket_locked(coord_id)["workers"].get(handle)
        if not w or w["state"] in ("killed", "spawning") or not w.get("session_id"):
            raise ValueError(f"active worker '@{handle}' not found")
        sid = w["session_id"]
    rpc("sessions/cancel", {"session_id": sid})
    return {"ok": True, "name": handle}


def kill_worker(coord_id, name):
    handle = (name or "").strip().lstrip("@").lower()
    with state_lock:
        w = get_bucket_locked(coord_id)["workers"].get(handle)
        if not w:
            raise ValueError(f"worker '@{handle}' not found")
        sid = w["session_id"]
        already_killed = w["state"] == "killed"
    delete_error = None
    if not already_killed and sid:
        try:
            rpc("sessions/cancel", {"session_id": sid})
        except Exception as exc:
            log_err(f"failed to cancel @{handle} ({sid}): {exc}")
        try:
            rpc("sessions/delete", {"session_id": sid})
        except Exception as exc:
            delete_error = str(exc)
            log_err(f"failed to delete @{handle} ({sid}): {exc}")
    with state_lock:
        workers = get_bucket_locked(coord_id)["workers"]
        if handle in workers and workers[handle].get("session_id") == sid:
            workers[handle]["state"] = "killed"
            workers[handle]["pending_post_ids"] = []
        if sid:
            worker_to_coordinator.pop(sid, None)
    append_post(coord_id, "system", f"@{handle} was killed", kind="system", explicit_mentions=[])
    persist_state(coord_id)
    broadcast_snapshot(coord_id)
    res = {"ok": True, "name": handle}
    if delete_error:
        res["warning"] = f"session delete failed: {delete_error}"
    return res


def stop_all_workers(coord_id):
    with state_lock:
        workers = get_bucket_locked(coord_id)["workers"]
        active = [(n, w["session_id"]) for n, w in workers.items() if w["state"] == "working"]
    cancelled = []
    for name, sid in active:
        try:
            rpc("sessions/cancel", {"session_id": sid})
            cancelled.append(name)
        except Exception as exc:
            log_err(f"failed to cancel @{name} ({sid}): {exc}")
    return {"ok": True, "cancelled": cancelled}


def handle_lifecycle_event(event):
    ev_type = event.get("type")
    sid = event.get("session_id")
    if not sid:
        return
    flush_payload = None
    changed = False
    coord_id = None
    outcome = (event.get("payload") or {}).get("outcome")
    with state_lock:
        coord_id = worker_to_coordinator.get(sid)
        if coord_id is None:
            return
        bucket = get_bucket_locked(coord_id)
        workers = bucket["workers"]
        board = bucket["board"]
        target_name = None
        for name, w in workers.items():
            if w.get("session_id") == sid:
                target_name = name
                break
        if target_name is None:
            return
        w = workers[target_name]
        if w["state"] == "killed":
            return
        if ev_type == "turn.started":
            if w["state"] != "working":
                w["state"] = "working"
                changed = True
        elif ev_type == "turn.ended":
            pending_ids = list(w.get("pending_post_ids") or [])
            if outcome == "cancelled":
                # Do not auto-restart a worker that the user explicitly stopped.
                w["pending_post_ids"] = []
                w["state"] = "idle" if w.get("persistent", True) else "done"
                changed = True
            elif pending_ids:
                pending_posts = [p for p in board if p["id"] in pending_ids]
                w["pending_post_ids"] = []
                w["last_seen_post_id"] = max(w.get("last_seen_post_id", 0), max(pending_ids))
                w["state"] = "working"
                flush_payload = (target_name, sid, pending_posts)
                changed = True
            elif not w.get("persistent", True):
                w["state"] = "done"
                changed = True
            else:
                w["state"] = "idle"
                changed = True
        elif ev_type == "session.deleted":
            w["state"] = "killed"
            w["pending_post_ids"] = []
            worker_to_coordinator.pop(sid, None)
            changed = True

    if changed and coord_id is not None:
        persist_state(coord_id)
        broadcast_snapshot(coord_id)

    if flush_payload and coord_id is not None:
        name, target_sid, posts = flush_payload
        try:
            rpc(
                "sessions/prompt",
                {"session_id": target_sid, "text": build_worker_wakeup_prompt(name, posts)},
            )
        except Exception as exc:
            with state_lock:
                workers = get_bucket_locked(coord_id)["workers"]
                if name in workers and workers[name]["state"] == "working":
                    workers[name]["state"] = "idle" if workers[name].get("persistent", True) else "done"
            log_err(f"failed to flush queued posts to @{name}: {exc}")
            persist_state(coord_id)
            broadcast_snapshot(coord_id)


def format_status_text(coord_id):
    with state_lock:
        bucket = get_bucket_locked(coord_id)
        swarm = bucket["swarm"]
        workers = bucket["workers"]
        board = bucket["board"]
        if not swarm:
            return f"No active swarm. Use `/swarm new <title>` or call `swarm_init`. {PANEL_LINK}"
        lines = [f"Swarm: **{swarm['title']}** ({len(board)} board posts)"]
        if not workers:
            lines.append("No workers yet.")
        else:
            for w in workers.values():
                mode = "persistent" if w.get("persistent", True) else "1-shot"
                model = f"{w['provider']}/{w['model']}" if w.get("model") else "default"
                lines.append(f"- @{w['name']} · {model} · {mode} · {w['state']}")
        lines.append(PANEL_LINK)
        return "\n".join(lines)


def handle_call_tool(req_id, params):
    name = params.get("name")
    args = params.get("input") or {}
    ctx = params.get("context") or {}
    session_id = ctx.get("session_id")
    coord_id = resolve_coordinator(session_id)
    try:
        if name == "swarm_init":
            sw = ensure_swarm(coord_id, title=args.get("title"), coordinator_session_id=session_id)
            try:
                rpc("ui/open-panel", {"panel_id": PANEL_ID, "session_id": session_id, "title": PANEL_TITLE})
            except Exception as exc:
                log_err(f"failed to open panel: {exc}")
            result = {**sw, "panel_link": PANEL_LINK}
        elif name == "swarm_add":
            result = add_worker(
                coord_id,
                name=args.get("name"),
                brief=args.get("brief"),
                provider=args.get("provider"),
                model=args.get("model"),
                persistent=args.get("persistent", True),
                cwd=args.get("cwd"),
                parent_session_id=coord_id if coord_id != "default" else session_id,
            )
        elif name == "swarm_post":
            body = str(args.get("body") or "").strip()
            if not body:
                raise ValueError("post body is required")
            ensure_swarm(coord_id, coordinator_session_id=coord_id if coord_id != "default" else session_id)
            author = resolve_author(coord_id, session_id)
            post = append_post(coord_id, author, body)
            broadcast_snapshot(coord_id)
            woken = wake_targets_for_post(coord_id, post)
            result = {"post": post, "woken": woken}
        elif name == "swarm_read":
            since_id = int(args.get("since_id") or 0)
            limit = min(int(args.get("limit") or 50), 200)
            with state_lock:
                board = get_bucket_locked(coord_id)["board"]
                posts = [p for p in board if p["id"] > since_id][-limit:]
            result = {"posts": posts}
        elif name == "swarm_status":
            with state_lock:
                result = snapshot_locked(coord_id)
        elif name == "swarm_model":
            result = switch_worker_model(
                coord_id,
                name=args.get("name"),
                provider=args.get("provider"),
                model=args.get("model"),
                thinking_variant=args.get("thinking_variant"),
            )
        elif name == "swarm_kill":
            result = kill_worker(coord_id, args.get("name"))
        else:
            result = {"error": f"unknown tool: {name}"}
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(result)})
    except Exception as exc:
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps({"error": str(exc)})})


def handle_slash_command(req_id, params):
    args = (params.get("args") or "").strip()
    session_id = params.get("session_id")
    coord_id = resolve_coordinator(session_id)
    try:
        if not args or args == "open":
            ensure_swarm(coord_id, coordinator_session_id=session_id)
            rpc("ui/open-panel", {"panel_id": PANEL_ID, "session_id": session_id, "title": PANEL_TITLE})
            out = format_status_text(coord_id)
        elif args.startswith("new"):
            title = args[3:].strip() or "Swarm"
            ensure_swarm(coord_id, title=title, coordinator_session_id=session_id, reset=True)
            rpc("ui/open-panel", {"panel_id": PANEL_ID, "session_id": session_id, "title": PANEL_TITLE})
            out = f"Started swarm **{title}**. {PANEL_LINK}"
        elif args == "status":
            out = format_status_text(coord_id)
        elif args == "stop":
            res = stop_all_workers(coord_id)
            names = ", ".join(f"@{n}" for n in res["cancelled"]) or "none"
            out = f"Cancelled running workers: {names}"
        else:
            out = f"Usage: /swarm [open | new <title> | status | stop] — {PANEL_LINK}"
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(out)})
    except Exception as exc:
        send({"jsonrpc": "2.0", "id": req_id, "result": json.dumps(f"error: {exc}")})


def handle_panel_action(req_id, params):
    payload = params.get("payload") or {}
    session_id = params.get("session_id")
    coord_id = resolve_coordinator(session_id)
    op = payload.get("op")
    try:
        if op == "get_state":
            with state_lock:
                res = {"ok": True, **snapshot_locked(coord_id)}
        elif op == "list_models":
            models = (rpc("models/list") or {}).get("models", [])
            res = {"ok": True, "models": models}
        elif op == "init_swarm":
            sw = ensure_swarm(coord_id, title=payload.get("title"), coordinator_session_id=session_id)
            res = {"ok": True, "swarm": sw}
        elif op == "add_worker":
            added = add_worker(
                coord_id,
                name=payload.get("name"),
                brief=payload.get("brief"),
                provider=payload.get("provider") or None,
                model=payload.get("model") or None,
                persistent=payload.get("persistent", True),
                cwd=payload.get("cwd") or None,
                parent_session_id=session_id,
            )
            res = {"ok": True, **added}
        elif op == "post":
            body = str(payload.get("body") or "").strip()
            if not body:
                raise ValueError("post body is empty")
            ensure_swarm(coord_id, coordinator_session_id=session_id)
            post = append_post(coord_id, "user", body)
            broadcast_snapshot(coord_id)
            woken = wake_targets_for_post(coord_id, post)
            res = {"ok": True, "post": post, "woken": woken}
        elif op == "switch_model":
            updated = switch_worker_model(
                coord_id,
                payload.get("name"),
                payload.get("provider"),
                payload.get("model"),
                payload.get("thinking_variant"),
            )
            res = {"ok": True, "worker": updated}
        elif op == "cancel_worker":
            res = cancel_worker(coord_id, payload.get("name"))
        elif op == "kill_worker":
            res = kill_worker(coord_id, payload.get("name"))
        elif op == "stop_all":
            res = stop_all_workers(coord_id)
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


TOOL_DEFS = [
    {
        "name": "swarm_init",
        "description": "Initialize a swarm for this session and open the Swarm workbench panel.",
        "input_schema": {
            "type": "object",
            "properties": {"title": {"type": "string"}},
        },
    },
    {
        "name": "swarm_add",
        "description": "Spawn a worker session in the swarm group with optional model pinning and persistence.",
        "input_schema": {
            "type": "object",
            "required": ["name", "brief"],
            "properties": {
                "name": {"type": "string", "description": "Lowercase worker handle (a-z, 0-9, -, _)."},
                "brief": {"type": "string", "description": "Initial assignment posted on the board."},
                "provider": {"type": "string"},
                "model": {"type": "string"},
                "persistent": {"type": "boolean", "default": True},
                "cwd": {"type": "string"},
            },
        },
    },
    {
        "name": "swarm_post",
        "description": "Post a message to the shared swarm board. @mentions wake targets (or queue if working).",
        "input_schema": {
            "type": "object",
            "required": ["body"],
            "properties": {"body": {"type": "string"}},
        },
    },
    {
        "name": "swarm_read",
        "description": "Read recent messages from the shared swarm board.",
        "input_schema": {
            "type": "object",
            "properties": {
                "since_id": {"type": "integer"},
                "limit": {"type": "integer"},
            },
        },
    },
    {
        "name": "swarm_status",
        "description": "Inspect the swarm metadata, worker roster, and board snapshot.",
        "input_schema": {"type": "object", "properties": {}},
    },
    {
        "name": "swarm_model",
        "description": "Switch a swarm worker's provider/model.",
        "input_schema": {
            "type": "object",
            "required": ["name", "provider", "model"],
            "properties": {
                "name": {"type": "string"},
                "provider": {"type": "string"},
                "model": {"type": "string"},
                "thinking_variant": {"type": "string"},
            },
        },
    },
    {
        "name": "swarm_kill",
        "description": "Cancel and delete a swarm worker's daemon session.",
        "input_schema": {
            "type": "object",
            "required": ["name"],
            "properties": {"name": {"type": "string"}},
        },
    },
]


def main():
    load_state()
    with concurrent.futures.ThreadPoolExecutor(max_workers=MAX_WORKERS) as pool:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue

            if "method" not in msg and "id" in msg:
                rid = msg["id"]
                with rpc_cv:
                    if rid in timed_out_rpc_set:
                        timed_out_rpc_set.discard(rid)
                        continue
                    if len(responses) >= MAX_RESPONSES:
                        oldest = next(iter(responses))
                        responses.pop(oldest, None)
                    responses[rid] = msg
                    rpc_cv.notify_all()
                continue

            method = msg.get("method")
            req_id = msg.get("id")
            params = msg.get("params") or {}

            if method == "on-register-tools":
                send({"jsonrpc": "2.0", "id": req_id, "result": TOOL_DEFS})
            elif method == "on-register-slash-commands":
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": [
                            {
                                "name": "/swarm",
                                "description": "Open and manage the swarm board and workers",
                                "handler_id": "swarm",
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
