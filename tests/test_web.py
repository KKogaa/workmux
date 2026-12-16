"""Tests for the input routes of `workmux web`."""

import json
import shlex
import socket
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import cast
from urllib.parse import quote

from .conftest import TmuxEnvironment, make_env_script, poll_until
from .test_workmux_send import start_agent_behind

RECORDING_AGENT = """
import subprocess
import sys
from pathlib import Path

workmux, received = sys.argv[1:]
subprocess.run(
    [workmux, "set-window-status", "done"], check=True, stdin=subprocess.DEVNULL
)
with Path(received).open("a") as log:
    print("ready", file=log, flush=True)
    for line in sys.stdin:
        print(line.rstrip("\\n"), file=log, flush=True)
"""


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def post(url: str, token: str, body: dict[str, str], **headers: str) -> int:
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
    command = shlex.join(
        ["exec", "python3", str(script), str(workmux_exe_path), str(received)]
    )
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
