"""Regression test for PR #17 - terminal echo preservation after pane handshake."""

from pathlib import Path

from .conftest import (
    MuxEnvironment,
    get_window_name,
    run_workmux_add,
    wait_for_pane_output,
    write_workmux_config,
)


def test_terminal_echo_is_enabled_after_handshake(
    mux_server: MuxEnvironment,
    workmux_exe_path: Path,
    repo_path: Path,
):
    """
    Ensures that when workmux sets up a pane with a command (using the handshake),
    it restores terminal echo before exec-ing the shell.

    The bug: PaneHandshake runs `stty -echo` before signaling readiness, then
    execs into the shell without restoring echo. Bash doesn't auto-fix this
    (unlike zsh's ZLE), leaving typed input invisible.

    The fix: Add `stty echo` before the exec.
    """
    env = mux_server
    branch_name = "test-echo"
    window_name = get_window_name(branch_name)

    # Force bash - zsh auto-fixes terminal state via ZLE, masking the bug
    env.configure_default_shell("/bin/bash")

    write_workmux_config(
        repo_path,
        panes=[{"command": "echo 'Ready'", "focus": True}],
    )

    run_workmux_add(env, workmux_exe_path, repo_path, branch_name)

    wait_for_pane_output(env, window_name, "Ready")

    marker = "__echo_check_abc123__"
    env.send_keys(window_name, marker, enter=False)

    wait_for_pane_output(env, window_name, marker, timeout=2.0)
