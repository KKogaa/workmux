"""Tests for `workmux chat`, which starts or finds the one chat session."""

import re
import shlex
import shutil
import subprocess
from pathlib import Path

import pytest

from .conftest import TmuxEnvironment, poll_until, run_workmux_command

CHAT_SESSION = "workmux-chat"

pytestmark = pytest.mark.tmux_only


def write_global_config(env: TmuxEnvironment, text: str) -> None:
    path = env.home_path / ".config" / "workmux" / "config.yaml"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def install_agent(env: TmuxEnvironment, installer, name: str = "claude") -> Path:
    log = env.tmp_path / f"{name}.log"
    installer.install(
        name,
        f"""#!/bin/sh
printf '%s|%s\\n' "$PWD" "$*" >> {shlex.quote(str(log))}
exec sleep 300
""",
    )
    return log


def launches(log: Path) -> list[str]:
    return log.read_text().splitlines() if log.exists() else []


def wait_for_launch(log: Path) -> str:
    assert poll_until(lambda: bool(launches(log)), timeout=10), "the harness never ran"
    return launches(log)[0]


def session_id_of(launch: str) -> str:
    match = re.search(r"--session-id (\S+)", launch)
    assert match, launch
    return match.group(1)


def chat_panes(env: TmuxEnvironment) -> list[str]:
    listing = env.tmux(
        ["list-panes", "-a", "-F", "#{session_name} #{pane_id}"]
    ).stdout.splitlines()
    return [line.split()[1] for line in listing if line.startswith(f"{CHAT_SESSION} ")]


def outside_tmux(env: TmuxEnvironment) -> dict[str, str]:
    """An environment without TMUX whose `tmux` can only reach the test server."""
    env.install_script(
        env.fake_bin_dir / "tmux",
        f'#!/bin/sh\nexec {shutil.which("tmux")} -S {shlex.quote(str(env.socket_path))} "$@"\n',
    )
    return {**env.env, "TMUX_TMPDIR": str(env.tmp_path)}


def active_window(env: TmuxEnvironment) -> str:
    return env.tmux(
        ["display-message", "-t", "test:", "-p", "#{window_id} #{pane_id}"]
    ).stdout.strip()


def test_starts_in_home_and_keeps_the_current_window(
    mux_server, workmux_exe_path, mux_repo_path, fake_agent_installer
):
    env = mux_server
    log = install_agent(env, fake_agent_installer)
    before = active_window(env)

    result = run_workmux_command(env, workmux_exe_path, mux_repo_path, "chat")

    cwd, args = wait_for_launch(log).split("|")
    assert Path(cwd).resolve() == env.home_path.resolve()
    session_id = session_id_of(args)
    assert "--model opus" in args
    assert session_id in result.stdout
    assert chat_panes(env)[0] in result.stdout
    assert active_window(env) == before


def test_uses_the_configured_harness_and_model_and_still_asks(
    mux_server, workmux_exe_path, mux_repo_path, fake_agent_installer
):
    env = mux_server
    log = install_agent(env, fake_agent_installer, "my-chat")
    write_global_config(
        env,
        """codemaxxing:
  enabled: true
chat:
  harness: claude
  model: sonnet
orchestrator:
  harnesses:
    claude:
      command: my-chat
      extra_args: ["--verbose", "--dangerously-skip-permissions"]
""",
    )

    run_workmux_command(env, workmux_exe_path, mux_repo_path, "chat")

    args = wait_for_launch(log).split("|")[1]
    assert "--model sonnet" in args
    assert "--verbose" in args
    assert "skip-permissions" not in args


def test_simultaneous_runs_outside_tmux_and_later_ones_report_one_session(
    mux_server, workmux_exe_path, mux_repo_path, fake_agent_installer
):
    env = mux_server
    log = install_agent(env, fake_agent_installer)
    both = f"{workmux_exe_path} chat & {workmux_exe_path} chat & wait"

    first = subprocess.run(
        ["sh", "-c", both],
        cwd=mux_repo_path,
        env=outside_tmux(env),
        capture_output=True,
        text=True,
        timeout=30,
    )
    again = run_workmux_command(env, workmux_exe_path, mux_repo_path, "chat")

    session_id = session_id_of(wait_for_launch(log))
    assert (first.stdout + again.stdout).count(session_id) == 3, first.stderr
    assert len(chat_panes(env)) == 1
    assert len(launches(log)) == 1


def test_starts_again_beside_windows_left_in_the_chat_session(
    mux_server, workmux_exe_path, mux_repo_path, fake_agent_installer
):
    env = mux_server
    log = install_agent(env, fake_agent_installer)
    run_workmux_command(env, workmux_exe_path, mux_repo_path, "chat")
    wait_for_launch(log)
    [old_pane] = chat_panes(env)
    env.tmux(["new-window", "-d", "-t", f"{CHAT_SESSION}:", "-n", "worker"])
    env.tmux(["kill-pane", "-t", old_pane])

    result = run_workmux_command(env, workmux_exe_path, mux_repo_path, "chat")

    assert result.stdout.startswith("Started the chat")
    assert poll_until(lambda: len(launches(log)) == 2, timeout=10)


def test_missing_harness_is_named_and_leaves_no_window(
    mux_server, workmux_exe_path, mux_repo_path
):
    env = mux_server
    write_global_config(
        env,
        """chat:
  harness: claude
orchestrator:
  harnesses:
    claude:
      command: no-such-harness
""",
    )

    result = run_workmux_command(
        env, workmux_exe_path, mux_repo_path, "chat", expect_fail=True
    )

    assert "'no-such-harness' is not installed" in result.stderr
    assert env.list_sessions() == ["test"]


def test_other_multiplexers_are_refused(mux_server, workmux_exe_path, mux_repo_path):
    env = mux_server
    result = run_workmux_command(
        env,
        workmux_exe_path,
        mux_repo_path,
        "chat",
        pre_run_env={"WORKMUX_BACKEND": "zellij"},
        expect_fail=True,
    )

    assert "workmux chat needs tmux" in result.stderr
    assert env.list_sessions() == ["test"]
