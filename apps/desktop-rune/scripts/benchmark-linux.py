#!/usr/bin/env python3
"""Measure an extracted Linux package in a dedicated 1440x1000 Xvfb display.

Requires python3-xlib, xvfb, xauth and openbox. Run with
  xvfb-run -a -s '-screen 0 1440x1000x24' python3 scripts/benchmark-linux.py /path/to/t3code
The first run creates the database. Subsequent runs reuse only this benchmark's home.
Use --thread to measure restoration from a synthetic 200-thread project with 100 messages.
Add --compare /path/to/previous/t3code to alternate builds using the same bundled server version.
Use --runs 1 --cycles 10 to sample memory across repeated Settings and dropdown opens.
"""

import argparse
import contextlib
import json
import sqlite3
import os
from pathlib import Path
import subprocess
import tempfile
import time

from Xlib import X, XK, display
from Xlib.ext import xtest


def shortcut(screen, name, modifier=None):
    keys = [modifier, name] if modifier else [name]
    codes = [screen.keysym_to_keycode(XK.string_to_keysym(key)) for key in keys]
    for code in codes:
        xtest.fake_input(screen, X.KeyPress, code)
    for code in reversed(codes):
        xtest.fake_input(screen, X.KeyRelease, code)
    screen.flush()


def pixels(root, x, y, width, height):
    return root.get_image(x, y, width, height, X.ZPixmap, 0xFFFFFFFF).data


def rss(pid):
    with open(f"/proc/{pid}/status") as status:
        return int(next(line for line in status if line.startswith("VmRSS:")).split()[1])


def desktop_stats(pid, suffix=""):
    """Only the window process and its own threads. No child CPU or resident pages."""
    proc = Path("/proc") / str(pid)
    fields = {}
    for name in ("status", "smaps_rollup"):
        for line in (proc / name).read_text().splitlines():
            key, _, value = line.partition(":")
            if key in {"Threads", "Rss", "Pss", "Pss_File", "Private_Dirty", "Private_Clean"}:
                fields[key] = int(value.split()[0])
    # Linux MAKE_PROCESS_CPUCLOCK(pid, CPUCLOCK_SCHED), nanoseconds since launch.
    cpu_ns = time.clock_gettime_ns((~pid << 3) | 2)
    return {
        f"desktop{suffix}_kib": fields["Rss"],
        f"desktop_pss{suffix}_kib": fields["Pss"],
        f"desktop_pss_file{suffix}_kib": fields["Pss_File"],
        f"desktop_private{suffix}_kib": fields["Private_Clean"] + fields["Private_Dirty"],
        f"desktop_private_dirty{suffix}_kib": fields["Private_Dirty"],
        f"desktop_threads{suffix}": fields["Threads"],
        f"desktop_cpu{suffix}_ms": round(cpu_ns / 1e6, 3),
    }


def opening(root, name, region, action):
    # Sample changes in the text itself. A small area keeps the capture cheap.
    # Sampling misses frames faster than the polling interval.
    start = time.monotonic()
    action()
    frames = []
    while time.monotonic() - start < 1:
        data = pixels(root, *region)
        if not frames or frames[-1][1] != data:
            frames.append((time.monotonic() - start, data))
        time.sleep(0.003)
    # Text is light on a dark background. Ignore tiny final differences in antialiasing.
    bright = [sum(value > 150 for value in data[1::4]) for _, data in frames]
    if bright[-1] < 100:
        raise RuntimeError(f"{name} text not visible")
    visible = next(t for (t, _), count in zip(frames, bright) if count >= bright[-1] * 0.8)
    return {
        f"{name}_visible_ms": round(visible * 1000, 1),
        f"{name}_last_change_ms": round(frames[-1][0] * 1000, 1),
    }


def settings(screen, root):
    # The General heading, then two options in the thread notifications dropdown.
    result = opening(root, "settings", (446, 174, 107, 32),
                     lambda: shortcut(screen, "comma", "Control_L"))

    def dropdown():
        xtest.fake_input(screen, X.MotionNotify, x=1110, y=292)
        xtest.fake_input(screen, X.ButtonPress, 1)
        xtest.fake_input(screen, X.ButtonRelease, 1)
        screen.flush()

    result.update(opening(root, "menu", (975, 340, 173, 55), dropdown))
    shortcut(screen, "Escape")
    time.sleep(0.35)
    shortcut(screen, "Escape")
    return result


def seed_thread(state):
    # The caller has just closed the app in a disposable home. Use the pinned
    # server's own schema, without creating a project or running a provider via RPC.
    now = "2026-12-24T12:30:00.000Z"
    project = "restore-project"
    selected = "restore-thread"
    workspace = state.parent.parent / "workspace"
    workspace.mkdir()
    with contextlib.closing(sqlite3.connect(state / "statev2.sqlite")) as db, db:
        db.execute("""INSERT INTO projection_projects
            (project_id, title, workspace_root, scripts_json, created_at, updated_at)
            VALUES (?, 'Example project', ?, '[]', ?, ?)""", (project, str(workspace), now, now))
        for index in range(200):
            tid = f"conversation-{index:06d}" if index else selected
            title = f"Project thread {index}" if index else "Reading the morning notes"
            thread = dict(
                createdBy="user", creationSource="web", id=tid, projectId=project, title=title,
                providerInstanceId="codex", modelSelection=dict(instanceId="codex", model="gpt-5"),
                runtimeMode="full-access", interactionMode="default", branch=None, worktreePath=None,
                activeProviderThreadId=None, forkedFrom=None, createdAt=now, updatedAt=now,
                lineage=dict(rootThreadId=tid, parentThreadId=None, relationshipToParent=None),
                archivedAt=None, settledOverride=None, settledAt=None, lastVisitedAt=now, deletedAt=None,
            )
            db.execute("""INSERT INTO orchestration_v2_projection_threads
                (thread_id, project_id, title, default_provider, provider_instance_id, runtime_mode,
                 interaction_mode, created_at, updated_at, payload_json)
                VALUES (?, ?, ?, 'codex', 'codex', 'full-access', 'default', ?, ?, ?)""",
                (tid, project, title, now, now, json.dumps(thread)))
        for i in range(1, 101):
            role = "user" if i % 2 else "assistant"
            text = ("Can you summarize the field notes for today?" if i % 2 else
                    "The morning train arrived at eight. We walked past the station to the library "
                    "and returned by the river.") + f" Note {i}."
            message = dict(id=f"note{i}", threadId=selected, role=role, text=text, attachments=[],
                           streaming=False, runId=None, nodeId=None, createdAt=now, updatedAt=now,
                           createdBy="user" if i % 2 else "agent", creationSource="web" if i % 2 else "provider")
            db.execute("""INSERT INTO orchestration_v2_projection_messages
                (message_id, thread_id, role, streaming, created_at, updated_at, payload_json, search_text)
                VALUES (?, ?, ?, 0, ?, ?, ?, ?)""", (message["id"], selected, role, now, now, json.dumps(message), text))
            item = dict(message, id=f"item{i}", messageId=message["id"], ordinal=i, type=role + "_message",
                        status="completed", title=None, parentItemId=None, startedAt=now, completedAt=now,
                        providerThreadId=None, providerTurnId=None, nativeItemRef=None, inputIntent="turn_start")
            db.execute("""INSERT INTO orchestration_v2_projection_turn_items
                (turn_item_id, thread_id, ordinal, type, status, updated_at, payload_json)
                VALUES (?, ?, ?, ?, 'completed', ?, ?)""", (item["id"], selected, i, item["type"], now, json.dumps(item)))
            db.execute("""INSERT INTO orchestration_v2_turn_item_positions
                (thread_id, turn_item_id, ordinal) VALUES (?, ?, ?)""", (selected, item["id"], i))
    # The setup launch can cache an empty list at the same log sequence as
    # this seed. Let the first restore fetch the actual rows from SQLite.
    for cache in (state / "rune-threads").glob("*/list.json"):
        cache.unlink()
    ui = state / "rune-ui-state.json"
    saved = json.loads(ui.read_text())
    saved["sidebar.openThread"] = [(state / "environment-id").read_text().strip(), selected]
    ui.write_text(json.dumps(saved))


def thread_pixels(root, app, start):
    # Measure the saved reply separately from the live thread title and the
    # dimmer composer placeholder. These regions assume the default dark theme.
    regions = {
        "reply_ms": ((470, 650, 270, 64), 130, 320),
        "header_ms": ((467, 124, 182, 24), 130, 320),
        "composer_ms": ((482, 782, 185, 24), 95, 150),
    }
    result = {}
    while len(result) < len(regions):
        for key, (region, level, threshold) in regions.items():
            if key not in result and sum(c > level for c in pixels(root, *region)[1::4]) > threshold:
                result[key] = round((time.monotonic() - start) * 1000, 1)
        if app.poll() is not None or time.monotonic() - start > 30:
            raise RuntimeError(f"Thread did not appear: {result}")
        time.sleep(0.004)
    return result


def measure(program, home, screen, run, cycles, thread=False):
    root = screen.screen().root
    state = home / ".t3-code-rune/userdata"
    trace = state / "logs/server.trace.ndjson"
    trace.unlink(missing_ok=True)
    env = {k: os.environ[k] for k in ("DISPLAY", "XAUTHORITY") if k in os.environ}
    env.update(HOME=str(home), XDG_RUNTIME_DIR=str(home), LANG="C.UTF-8", PATH="/usr/bin:/bin")
    epoch_ns = time.time_ns()
    start = time.monotonic()
    with subprocess.Popen([program], env=env, cwd=home) as app:
        try:
            # The title is hidden behind the original startup screen. Measure it
            # separately from the server's actual event times (trace writes lag).
            while max(pixels(root, 180, 120, 200, 36)[1::4]) < 150:
                if app.poll() is not None or time.monotonic() - start > 45:
                    raise RuntimeError("No visible window title")
                time.sleep(0.003)
            title = time.monotonic() - start
            visible = thread_pixels(root, app, start) if thread else {}
            while not trace.exists() or b'"environment.auth.session"' not in trace.read_bytes():
                if app.poll() is not None or time.monotonic() - start > 45:
                    raise RuntimeError("No authenticated server session")
                time.sleep(0.05)
            spans = {}
            for line in trace.read_bytes().splitlines(keepends=True):
                if line.endswith(b"\n"):
                    event = json.loads(line)
                    if "endTimeUnixNano" in event:
                        spans.setdefault(event["name"], int(event["endTimeUnixNano"]))
            server = json.loads((state / "server-runtime.json").read_text())["pid"]
            connected = spans["environment.auth.session"]
            time.sleep(max(0, 3 + (connected - time.time_ns()) / 1e9))
            result = {
                "run": run,
                "title_ms": round(title * 1000, 1),
                "server_ready_ms": round((spans["server.startup.ready.publish"] - epoch_ns) / 1e6, 1),
                "connected_ms": round((connected - epoch_ns) / 1e6, 1),
                **desktop_stats(app.pid),
                "server_kib": rss(server),
            }
            for cycle in range(cycles):
                sample = settings(screen, root)
                time.sleep(0.6)
                sample.update(
                    cycle=cycle,
                    **desktop_stats(app.pid, "_after_close"),
                    server_after_close_kib=rss(server),
                )
                print(json.dumps({**result, **sample}), flush=True)
            shortcut(screen, "F4", "Alt_L")
            app.wait(timeout=12)
            if thread:
                # Subscription spans finish only when the program exits.
                for line in trace.read_text().splitlines():
                    event = json.loads(line)
                    for method in ("subscribeShell", "subscribeThread"):
                        if event["name"] == "ws.rpc.orchestration." + method:
                            ms = (int(event["startTimeUnixNano"]) - epoch_ns) / 1e6
                            visible[method] = min(visible.get(method, float("inf")), round(ms, 1))
                print(json.dumps({**result, **visible}), flush=True)
        finally:
            if app.poll() is None:
                app.terminate()
                try:
                    app.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    app.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("program", type=Path)
    parser.add_argument("--runs", type=int, default=6)
    parser.add_argument("--cycles", type=int, default=1, help="Settings opens per launch")
    parser.add_argument("--thread", action="store_true", help="Restore a saved thread instead of opening Settings")
    parser.add_argument("--compare", type=Path, help="Previous build for paired thread launches")
    args = parser.parse_args()
    if args.compare and not args.thread:
        parser.error("--compare requires --thread")
    if args.runs < 1 or args.cycles < 1:
        parser.error("runs and cycles must be positive")
    screen = display.Display()
    monitor = screen.screen()
    if monitor.root.query_tree().children or (monitor.width_in_pixels, monitor.height_in_pixels) != (1440, 1000):
        parser.error("Use a new Xvfb display as shown in the script")
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        state = home / ".t3-code-rune/userdata"
        state.mkdir(parents=True)
        (state / "client-settings.json").write_text('{"onboardingCompletedAt":"2025-01-01T00:00:00Z"}')
        (state / "rune-ui-state.json").write_text('{"welcome.sign-in-skipped":true}')
        with subprocess.Popen(["openbox"], env={**os.environ, "HOME": tmp},
                              stdout=subprocess.DEVNULL) as wm:
            try:
                time.sleep(0.4)
                if args.thread:
                    measure(args.program.resolve(), home, screen, 0, 0)
                    seed_thread(state)
                for run in range(args.runs):
                    if args.compare:
                        pair = [("previous", args.compare), ("current", args.program)]
                        if run % 2:
                            pair.reverse()
                        for label, program in pair:
                            measure(program.resolve(), home, screen, f"{label}-{run}", 0, True)
                    else:
                        measure(args.program.resolve(), home, screen, run, 0 if args.thread else args.cycles, args.thread)
            finally:
                wm.terminate()


if __name__ == "__main__":
    main()
