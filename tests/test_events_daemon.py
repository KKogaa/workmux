"""Headless event broker and tmux pane-lifecycle hooks daemon tests."""

import json
import os
import signal
import socket
import struct
from pathlib import Path

import pytest

from .conftest import TmuxEnvironment, poll_until

pytestmark = pytest.mark.tmux_only


def _setup_tmux_env(env: TmuxEnvironment) -> None:
    env.env["TMPDIR"] = "/tmp"
    env.tmux(["set-environment", "-g", "TMPDIR", "/tmp"])
    env.env["TMUX"] = f"{env.socket_path},0,0"
    assert env.runner_pane_id is not None
    env.env["TMUX_PANE"] = env.runner_pane_id


def _daemon_pid(env: TmuxEnvironment) -> str:
    return env.tmux(
        ["show-option", "-gqv", "@workmux_sidebar_daemon_pid"]
    ).stdout.strip()


def _parse_broker_socket(status_stdout: str) -> Path:
    for line in status_stdout.splitlines():
        if line.startswith("broker: "):
            rest = line.removeprefix("broker: ")
            path_str = rest.split(" (", 1)[0]
            return Path(path_str)
    raise AssertionError(f"broker line missing from status output:\n{status_stdout}")


def _write_frame(sock: socket.socket, payload: dict) -> None:
    data = json.dumps(payload).encode("utf-8")
    sock.sendall(struct.pack(">I", len(data)) + data)


def _read_frame(sock: socket.socket) -> dict:
    header = b""
    while len(header) < 4:
        chunk = sock.recv(4 - len(header))
        if not chunk:
            raise EOFError("socket closed reading frame header")
        header += chunk
    length = struct.unpack(">I", header)[0]
    body = b""
    while len(body) < length:
        chunk = sock.recv(length - len(body))
        if not chunk:
            raise EOFError("socket closed reading frame body")
        body += chunk
    return json.loads(body.decode("utf-8"))


def _write_config(env: TmuxEnvironment, content: str) -> None:
    config = env.home_path / ".config/workmux/config.yaml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(content)


def _daemon_run(env: TmuxEnvironment, exe: Path, action: str, check: bool = True):
    return env.run_command([str(exe), "daemon", action], check=check)


def test_daemon_on_headless_and_event_wakeup(
    mux_server: TmuxEnvironment, workmux_exe_path: Path
):
    env = mux_server
    _setup_tmux_env(env)
    _write_config(env, "sidebar:\n  git_status: false\n")

    try:
        _daemon_run(env, workmux_exe_path, "on")
        pid = _daemon_pid(env)
        assert pid.isdecimal()

        status = _daemon_run(env, workmux_exe_path, "status").stdout
        broker_sock = _parse_broker_socket(status)
        assert "(listening)" in status
        assert "hooks: 8/8" in status
        assert "sidebar: off" in status

        roles = env.tmux(["list-panes", "-a", "-F", "#{@workmux_role}"]).stdout
        assert "sidebar" not in roles.split()

        hooks = (
            env.tmux(["show-hooks", "-g"]).stdout
            + env.tmux(["show-hooks", "-gw"]).stdout
        )
        assert "pane-exited[98]" in hooks
        assert "after-kill-pane[98]" in hooks
        assert "after-kill-pane[99]" not in hooks

        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
            client.settimeout(5.0)
            client.connect(str(broker_sock))
            _write_frame(
                client,
                {"op": "subscribe", "topics": ["pane-lifecycle"], "since": {}},
            )
            pane = env.tmux(
                ["new-window", "-d", "-P", "-F", "#{pane_id}", "/bin/sh"]
            ).stdout.strip()
            env.tmux(["kill-pane", "-t", pane])
            seen_kinds = []
            while "pane-killed" not in seen_kinds:
                msg = _read_frame(client)
                assert msg["op"] == "event"
                assert msg["event"]["topic"] == "pane-lifecycle"
                seen_kinds.append(msg["event"]["kind"])
    finally:
        _daemon_run(env, workmux_exe_path, "off")


def test_daemon_start_idempotent_and_survives_sidebar_toggle(
    mux_server: TmuxEnvironment, workmux_exe_path: Path
):
    env = mux_server
    _setup_tmux_env(env)
    _write_config(env, "sidebar:\n  git_status: false\n")

    try:
        _daemon_run(env, workmux_exe_path, "on")
        pid1 = _daemon_pid(env)
        assert pid1.isdecimal()

        _daemon_run(env, workmux_exe_path, "on")
        assert _daemon_pid(env) == pid1

        env.run_command([str(workmux_exe_path), "sidebar", "on"])
        assert _daemon_pid(env) == pid1

        refusal = env.run_command([str(workmux_exe_path), "daemon", "off"], check=False)
        assert refusal.returncode != 0
        assert "workmux sidebar off" in (refusal.stderr + refusal.stdout)

        env.run_command([str(workmux_exe_path), "sidebar", "off"])
        assert _daemon_pid(env) == pid1

        roles = env.tmux(["list-panes", "-a", "-F", "#{@workmux_role}"]).stdout
        assert "sidebar" not in roles.split()

        hooks = (
            env.tmux(["show-hooks", "-g"]).stdout
            + env.tmux(["show-hooks", "-gw"]).stdout
        )
        assert "pane-exited[98]" in hooks
        assert "after-new-window[99]" not in hooks
        assert "after-kill-pane[99]" not in hooks

        status = _daemon_run(env, workmux_exe_path, "status").stdout
        assert "(listening)" in status
        assert "hooks: 8/8" in status
        assert "sidebar: off" in status
    finally:
        env.run_command([str(workmux_exe_path), "sidebar", "off"], check=False)
        _daemon_run(env, workmux_exe_path, "off")


def test_daemon_status_reports_state_without_starting(
    mux_server: TmuxEnvironment, workmux_exe_path: Path
):
    env = mux_server
    _setup_tmux_env(env)

    result = _daemon_run(env, workmux_exe_path, "status")
    assert result.returncode == 0
    assert "pid: none" in result.stdout
    assert "(missing)" in result.stdout
    assert "hooks: 0/8" in result.stdout
    assert "sidebar: off" in result.stdout
    assert not _daemon_pid(env)


def test_daemon_off_cleans_hooks_and_socket(
    mux_server: TmuxEnvironment, workmux_exe_path: Path
):
    env = mux_server
    _setup_tmux_env(env)
    _write_config(env, "sidebar:\n  git_status: false\n")

    _daemon_run(env, workmux_exe_path, "on")
    status = _daemon_run(env, workmux_exe_path, "status").stdout
    broker_sock = _parse_broker_socket(status)
    assert broker_sock.exists()

    _daemon_run(env, workmux_exe_path, "off")
    assert not broker_sock.exists()
    assert not _daemon_pid(env)
    hooks = (
        env.tmux(["show-hooks", "-g"]).stdout + env.tmux(["show-hooks", "-gw"]).stdout
    )
    assert "pane-exited[98]" not in hooks
    assert "after-kill-pane[98]" not in hooks

    second = _daemon_run(env, workmux_exe_path, "off")
    assert second.returncode == 0


def test_daemon_recovers_from_sigkill_stale_socket(
    mux_server: TmuxEnvironment, workmux_exe_path: Path
):
    env = mux_server
    _setup_tmux_env(env)
    _write_config(env, "sidebar:\n  git_status: false\n")

    try:
        _daemon_run(env, workmux_exe_path, "on")
        old_pid = int(_daemon_pid(env))
        broker_sock = _parse_broker_socket(
            _daemon_run(env, workmux_exe_path, "status").stdout
        )
        os.kill(old_pid, signal.SIGKILL)
        assert poll_until(
            lambda: "stale" in _daemon_run(env, workmux_exe_path, "status").stdout
            or "missing" in _daemon_run(env, workmux_exe_path, "status").stdout,
            timeout=4,
        )

        _daemon_run(env, workmux_exe_path, "on")
        new_pid = int(_daemon_pid(env))
        assert new_pid != old_pid
        assert broker_sock.exists()

        status = _daemon_run(env, workmux_exe_path, "status").stdout
        assert "(listening)" in status
        assert "hooks: 8/8" in status
    finally:
        _daemon_run(env, workmux_exe_path, "off")


def test_events_daemon_config_always_vs_manual(
    mux_server: TmuxEnvironment, workmux_exe_path: Path, mux_repo_path: Path
):
    env = mux_server
    _setup_tmux_env(env)
    _write_config(
        env,
        "sidebar:\n  git_status: false\nevents:\n  daemon: manual\n",
    )

    try:
        env.run_command(
            [str(workmux_exe_path), "add", "manual-branch"], cwd=mux_repo_path
        )
        assert not _daemon_pid(env)

        _write_config(
            env,
            "sidebar:\n  git_status: false\nevents:\n  daemon: always\n",
        )
        env.run_command(
            [str(workmux_exe_path), "add", "auto-branch"], cwd=mux_repo_path
        )
        assert _daemon_pid(env).isdecimal()
        status = _daemon_run(env, workmux_exe_path, "status").stdout
        assert "(listening)" in status
    finally:
        _daemon_run(env, workmux_exe_path, "off")


def test_daemon_on_fails_cleanly_when_broker_disabled(
    mux_server: TmuxEnvironment, workmux_exe_path: Path
):
    env = mux_server
    _setup_tmux_env(env)
    _write_config(env, "events:\n  broker: false\n")

    result = _daemon_run(env, workmux_exe_path, "on", check=False)
    assert result.returncode != 0
    assert "events.broker: false" in (result.stderr + result.stdout)
