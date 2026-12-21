"""Tests for tmux pane-base-index configuration compatibility.

These tests are tmux-specific because they test pane-base-index and
base-index configuration options that only exist in tmux.

WezTerm: Does not have pane-base-index or base-index configuration options.
"""

import pytest
from pathlib import Path
from typing import cast


from .conftest import (
    MuxEnvironment,
    TmuxEnvironment,
    get_window_name,
    run_workmux_add,
    write_workmux_config,
)


@pytest.mark.tmux_only
def test_pane_base_index_1_works_with_pane_ids(
    mux_server: MuxEnvironment, workmux_exe_path: Path, repo_path: Path
):
    """
    Verifies that workmux works correctly with pane-base-index 1 using pane IDs.

    This test configures tmux with pane-base-index 1 (making panes 1-indexed instead
    of 0-indexed) and verifies that workmux successfully creates panes using pane IDs.
    """
    env = cast(TmuxEnvironment, mux_server)
    branch_name = "test-pane-index"
    window_name = get_window_name(branch_name)

    env.tmux(["set-option", "-g", "pane-base-index", "1"])

    env.tmux(["set-option", "-g", "base-index", "1"])

    write_workmux_config(
        repo_path,
        panes=[
            {"command": "echo 'hello'", "focus": True},
            {"split": "horizontal", "size": 30},
        ],
    )

    run_workmux_add(env, workmux_exe_path, repo_path, branch_name)

    list_windows = env.tmux(
        ["list-windows", "-F", "#{window_name}"]
    ).stdout.splitlines()
    assert window_name in list_windows

    pane_count = env.tmux(
        ["list-panes", "-t", window_name, "-F", "#{pane_id}"]
    ).stdout.splitlines()
    assert len(pane_count) == 2, f"Expected 2 panes, got {len(pane_count)}"


@pytest.mark.tmux_only
def test_pane_base_index_1_with_multiple_panes(
    mux_server: MuxEnvironment, workmux_exe_path: Path, repo_path: Path
):
    """
    Verifies that workmux works correctly with pane-base-index 1 with multiple panes.

    This comprehensive test validates the pane ID-based targeting with complex layouts.
    """
    env = cast(TmuxEnvironment, mux_server)
    branch_name = "test-pane-index-fixed"
    window_name = get_window_name(branch_name)

    env.tmux(["set-option", "-g", "pane-base-index", "1"])
    env.tmux(["set-option", "-g", "base-index", "1"])

    write_workmux_config(
        repo_path,
        panes=[
            {"focus": True},
            {"split": "horizontal", "size": 30},
            {"split": "vertical"},
        ],
    )

    run_workmux_add(env, workmux_exe_path, repo_path, branch_name)

    list_windows = env.tmux(
        ["list-windows", "-F", "#{window_name}"]
    ).stdout.splitlines()
    assert window_name in list_windows

    pane_count = env.tmux(
        ["list-panes", "-t", window_name, "-F", "#{pane_id}"]
    ).stdout.splitlines()
    assert len(pane_count) == 3, f"Expected 3 panes, got {len(pane_count)}"


@pytest.mark.tmux_only
def test_default_pane_base_index_0_works(
    mux_server: MuxEnvironment, workmux_exe_path: Path, repo_path: Path
):
    """
    Verifies that workmux works correctly with default pane-base-index 0.

    This is a control test to ensure the existing behavior works.
    """
    env = cast(TmuxEnvironment, mux_server)
    branch_name = "test-default-index"
    window_name = get_window_name(branch_name)

    env.tmux(["set-option", "-g", "pane-base-index", "0"])

    write_workmux_config(
        repo_path,
        panes=[
            {"focus": True},
            {"split": "horizontal", "size": 30},
            {"split": "vertical"},
        ],
    )

    run_workmux_add(env, workmux_exe_path, repo_path, branch_name)

    list_windows = env.tmux(
        ["list-windows", "-F", "#{window_name}"]
    ).stdout.splitlines()
    assert window_name in list_windows

    pane_count = env.tmux(
        ["list-panes", "-t", window_name, "-F", "#{pane_id}"]
    ).stdout.splitlines()
    assert len(pane_count) == 3, f"Expected 3 panes, got {len(pane_count)}"
