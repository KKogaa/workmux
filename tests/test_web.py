"""Tests for `workmux web`: the input routes and the background server."""

import json
import os
import shlex
import signal
import socket
import stat
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, cast
from urllib.parse import quote

from .conftest import TmuxEnvironment, make_env_script, poll_until
from .support.agent_state import list_agent_state_files, read_agent_state
from .test_workmux_send import start_agent_behind

RECORDING_AGENT = """
import subprocess
import sys
from pathlib import Path

workmux, received, dialog = sys.argv[1:]
subprocess.run(
    [workmux, "set-window-status", "done"], check=True, stdin=subprocess.DEVNULL
)
with Path(received).open("a") as log:
    print("ready", file=log, flush=True)
    for line in sys.stdin:
        print(line.rstrip("\\n"), file=log, flush=True)
        if line == "open a dialog\\n":
            print(Path(dialog).read_text(), flush=True)
"""


DIALOG = """\
──────────────────────────────
 Bash command
 touch probe-file.txt

 Do you want to proceed?
 ❯ 1. Yes
   2. No

 esc to cancel
"""


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def get(url: str, token: str) -> dict[str, Any]:
    request = urllib.request.Request(url, headers={"Authorization": f"Bearer {token}"})
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.load(response)


def post(url: str, token: str, body: dict[str, Any], **headers: str) -> int:
    request = urllib.request.Request(
        url,
        data=json.dumps(body).encode(),
        headers={"Authorization": f"Bearer {token}", **headers},
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status
    except urllib.error.HTTPError as error:
        return error.code


def test_panel_types_prompts_and_keys_into_a_listed_agent(
    mux_server: TmuxEnvironment,
    workmux_exe_path: Path,
    mux_repo_path: Path,
    tmp_path: Path,
):
    env = mux_server
    state = {"XDG_STATE_HOME": env.env["XDG_STATE_HOME"]}
    agent = start_agent_behind(
        env, workmux_exe_path, mux_repo_path, "feature-web", "done"
    )
    script = tmp_path / "recording_agent.py"
    script.write_text(RECORDING_AGENT)
    received = tmp_path / "received"
    dialog = tmp_path / "dialog.txt"
    dialog.write_text(DIALOG)
    agent_args = [str(script), str(workmux_exe_path), str(received), str(dialog)]
    command = shlex.join(["exec", "python3", *agent_args])
    env.send_keys(agent.window, make_env_script(env, command, state))
    assert poll_until(received.exists, timeout=10), "agent did not start"

    port = free_port()
    output = tmp_path / "panel.log"
    serve = shlex.join(
        [str(workmux_exe_path), "web", "--no-tailscale", "--port", str(port)]
    )
    env.send_keys(
        "test:0",
        make_env_script(env, f"exec {serve} > {shlex.quote(str(output))}", state),
    )
    assert poll_until(
        lambda: output.exists() and "Press Ctrl-C" in output.read_text(), timeout=10
    ), "panel did not start"
    token = output.read_text().split("/auth?token=")[1].split()[0]
    pane = env.tmux(
        ["display-message", "-p", "-t", agent.window, "#{pane_id}"]
    ).stdout.strip()
    agents = f"http://127.0.0.1:{port}/api/agents"
    mine = f"{agents}/{quote(pane, safe='')}"
    untracked = f"{agents}/{quote(cast(str, env.runner_pane_id), safe='')}"
    # A done state from this second would hold the send back to the next.
    time.sleep(1)

    assert post(f"{untracked}/send", token, {"text": "stray"}) == 404
    assert post(f"{untracked}/key", token, {"key": "enter"}) == 404
    assert (
        post(f"{mine}/send", token, {"text": "evil"}, Origin="http://evil.example")
        == 403
    )
    assert post(f"{mine}/send", token, {"text": "hello from the phone"}) == 200
    assert post(f"{mine}/key", token, {"key": "yes"}) == 200

    expected = ["ready", "hello from the phone", "y"]
    assert poll_until(
        lambda: received.read_text().splitlines() == expected, timeout=10
    ), received.read_text()

    assert post(f"{mine}/send", token, {"text": "open a dialog"}) == 200
    for state_file in list_agent_state_files(env):
        recorded = read_agent_state(state_file)
        state_file.write_text(json.dumps({**recorded, "agent_kind": "claude"}))
    assert poll_until(
        lambda: get(f"{mine}/output", token)["dialog"] is not None, timeout=10
    ), "the dialog was not read"
    shown = get(f"{mine}/output", token)["dialog"]
    stale = "0" * len(shown["id"])

    assert post(f"{mine}/send", token, {"text": "typed into a dialog"}) == 409
    assert post(f"{mine}/key", token, {"key": "yes"}) == 409
    assert post(f"{mine}/key", token, {"key": "yes", "dialog": stale}) == 409
    assert post(f"{mine}/key", token, {"key": "9", "dialog": shown["id"]}) == 409
    assert post(f"{mine}/key", token, {"key": "1"}) == 409
    old_shape = {"question": shown["question"], "detail": shown["detail"]}
    assert post(f"{mine}/key", token, {"key": "yes", "dialog": old_shape}) == 400
    assert post(f"{mine}/key", token, {"key": "yes", "dialog": shown["id"]}) == 200
    assert post(f"{mine}/key", token, {"key": "enter"}) == 200

    expected += ["open a dialog", "1"]
    assert poll_until(
        lambda: received.read_text().splitlines() == expected, timeout=10
    ), received.read_text()


def test_detached_server_starts_once_reports_and_stops(
    mux_server: TmuxEnvironment,
    workmux_exe_path: Path,
    mux_repo_path: Path,
):
    env = mux_server
    state_dir = Path(env.env["XDG_STATE_HOME"]) / "workmux"
    record = state_dir / "web.json"
    # Without TMUX the detached server would read the default tmux server.
    env.env["TMUX"] = f"{env.socket_path},0,0"

    def web(*args: str) -> str:
        return subprocess.run(
            [str(workmux_exe_path), "web", *args],
            cwd=mux_repo_path,
            env=env.env,
            capture_output=True,
            text=True,
            timeout=30,
            check=True,
        ).stdout

    def status(*args: str) -> dict[str, Any]:
        return json.loads(web("status", "--json", *args))

    assert status() == {"running": False}
    try:
        started = web("--detach", "--no-tailscale")
        assert "Running in the background" in started
        saved = json.loads(record.read_text())
        token = saved["token"]
        assert token in started
        assert stat.S_IMODE(record.stat().st_mode) == 0o600
        assert get(f"{saved['local_url']}/healthz", "") == {"ok": True}
        assert "agents" in get(f"{saved['local_url']}/api/agents", token)

        for command in (["--detach", "--no-tailscale"], ["--no-tailscale"]):
            again = web(*command)
            assert "Already running" in again
            assert token in again
        running = status()
        assert running["running"] and running["mode"] == "localhost"
        assert running["pid"] == saved["pid"]
        assert token not in web("status") + web("status", "--json")
        assert token in status("--qr")["pairing_url"]

        assert "Web panel stopped." in web("stop")
        assert not record.exists()
        assert status() == {"running": False}

        assert "Running in the background" in web("--toggle", "--no-tailscale")
        second = json.loads(record.read_text())
        assert second["pid"] != saved["pid"]
        assert "Web panel stopped." in web("--toggle")
        assert not record.exists()

        # A server that was killed leaves its record behind.
        web("--detach", "--no-tailscale")
        pid = json.loads(record.read_text())["pid"]
        os.kill(pid, signal.SIGKILL)
        assert poll_until(lambda: not status()["running"], timeout=10)
        assert "removed its stale state" in web("stop")
        assert not record.exists()
    finally:
        web("stop")
