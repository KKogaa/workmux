"""Tests for shell initialization and login shell behavior."""

import pytest

from ..conftest import (
    MuxEnvironment,
    ShellCommands,
    poll_until,
    wait_for_file,
    write_workmux_config,
)
from .conftest import add_branch_and_get_worktree


@pytest.mark.tmux_only
class TestLoginShell:
    """Tests that workmux starts shells as login shells."""

    def test_panes_start_as_login_shells(
        self,
        mux_server: MuxEnvironment,
        workmux_exe_path,
        repo_path,
        shell_cmd: ShellCommands,
    ):
        """
        Verifies that panes are started as login shells by checking if
        the shell's RC file is sourced.
        """
        env = mux_server
        branch_name = "feature-login-shell"
        marker_file = env.home_path / "profile_loaded"

        env.configure_default_shell(shell_cmd.path)

        rc_path = env.home_path / shell_cmd.rc_filename
        with rc_path.open("a") as f:
            f.write(f"touch {marker_file}\n")

        write_workmux_config(repo_path, panes=[{"command": "echo 'starting pane'"}])

        add_branch_and_get_worktree(env, workmux_exe_path, repo_path, branch_name)

        wait_for_file(env, marker_file, timeout=5.0)

    def test_split_panes_start_as_login_shells(
        self,
        mux_server: MuxEnvironment,
        workmux_exe_path,
        repo_path,
        shell_cmd: ShellCommands,
    ):
        """
        Verifies that split panes are also started as login shells.
        """
        env = mux_server
        branch_name = "feature-split-login"
        log_file = env.home_path / "profile_log"

        env.configure_default_shell(shell_cmd.path)

        rc_path = env.home_path / shell_cmd.rc_filename
        with rc_path.open("a") as f:
            f.write(shell_cmd.append_to_file("loaded", str(log_file)) + "\n")

        write_workmux_config(
            repo_path,
            panes=[
                {"command": "echo pane1"},
                {"split": "horizontal", "command": "echo pane2"},
            ],
        )

        add_branch_and_get_worktree(env, workmux_exe_path, repo_path, branch_name)

        def check_log_lines():
            if not log_file.exists():
                return False
            content = log_file.read_text()
            return content.strip().count("loaded") >= 2

        assert poll_until(check_log_lines, timeout=5.0), (
            f"Expected 2 login shells, log content:\n"
            f"{log_file.read_text() if log_file.exists() else 'File not found'}"
        )
