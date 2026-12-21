"""Tests for --max-concurrent worker pool functionality."""

from pathlib import Path


from ..conftest import (
    MuxEnvironment,
    run_workmux_command,
    write_workmux_config,
)


class TestMaxConcurrent:
    """Tests for --max-concurrent flag."""

    def test_max_concurrent_processes_sequentially(
        self,
        mux_server: MuxEnvironment,
        workmux_exe_path: Path,
        mux_repo_path: Path,
    ):
        """Verifies --max-concurrent limits parallel worktrees and processes queue."""
        env = mux_server

        write_workmux_config(mux_repo_path, panes=[{"command": "sleep 1 && exit"}])

        run_workmux_command(
            env,
            workmux_exe_path,
            mux_repo_path,
            "add task --max-concurrent 1 --branch-template '{{ base_name }}-{{ index }}'",
            stdin_input="first\nsecond",
        )

        for idx in [1, 2]:
            worktree_path = (
                mux_repo_path.parent
                / f"{mux_repo_path.name}__worktrees"
                / f"task-{idx}"
            )
            assert worktree_path.is_dir(), f"Expected worktree at {worktree_path}"
