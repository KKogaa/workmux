"""Tests for orphan directory cleanup during `workmux add`."""

from ..conftest import (
    get_worktree_path,
    run_workmux_command,
    run_workmux_remove,
    write_workmux_config,
)
from .conftest import add_branch_and_get_worktree


class TestOrphanDirectoryCleanup:
    """Tests for auto-removal of orphan directories when creating worktrees."""

    def test_add_removes_empty_orphan_directory(
        self, mux_server, workmux_exe_path, repo_path
    ):
        """
        Verifies that `workmux add` removes an empty orphan directory
        (exists on disk but not registered with git).
        """
        env = mux_server
        branch_name = "feature-orphan-empty"

        write_workmux_config(repo_path)

        worktree_path = get_worktree_path(repo_path, branch_name)
        worktree_path.mkdir(parents=True)

        result = env.run_command(
            ["git", "worktree", "list", "--porcelain"], cwd=repo_path
        )
        assert str(worktree_path) not in result.stdout

        actual_path = add_branch_and_get_worktree(
            env, workmux_exe_path, repo_path, branch_name
        )

        assert actual_path.is_dir()
        assert (actual_path / ".git").exists()

        result = env.run_command(["git", "worktree", "list"], cwd=repo_path)
        assert branch_name in result.stdout

    def test_add_removes_orphan_directory_with_nested_empty_dirs(
        self, mux_server, workmux_exe_path, repo_path
    ):
        """
        Verifies that `workmux add` removes an orphan directory containing
        only nested empty subdirectories (common when build tools recreate paths).
        """
        env = mux_server
        branch_name = "feature-orphan-nested"

        write_workmux_config(repo_path)

        worktree_path = get_worktree_path(repo_path, branch_name)
        (worktree_path / "workspaces" / "web" / ".next" / "types").mkdir(parents=True)

        actual_path = add_branch_and_get_worktree(
            env, workmux_exe_path, repo_path, branch_name
        )

        assert actual_path.is_dir()
        assert (actual_path / ".git").exists()

    def test_add_removes_orphan_directory_with_build_artifacts(
        self, mux_server, workmux_exe_path, repo_path
    ):
        """
        Verifies that `workmux add` removes an orphan directory containing
        build artifacts (files created by background processes after cleanup).
        """
        env = mux_server
        branch_name = "feature-orphan-artifacts"

        write_workmux_config(repo_path)

        worktree_path = get_worktree_path(repo_path, branch_name)
        next_types_dir = worktree_path / "workspaces" / "web" / ".next" / "types"
        next_types_dir.mkdir(parents=True)

        (next_types_dir / "routes.d.ts").write_text("// generated routes")
        (next_types_dir / "validator.ts").write_text("// generated validator")

        actual_path = add_branch_and_get_worktree(
            env, workmux_exe_path, repo_path, branch_name
        )

        assert actual_path.is_dir()
        assert (actual_path / ".git").exists()

    def test_add_fails_for_orphan_directory_with_git_resource(
        self, mux_server, workmux_exe_path, repo_path
    ):
        """
        Verifies that `workmux add` refuses to remove an orphan directory
        that contains a .git file/folder (could be corrupted worktree or manual clone).
        """
        env = mux_server
        branch_name = "feature-orphan-git"

        write_workmux_config(repo_path)

        worktree_path = get_worktree_path(repo_path, branch_name)
        worktree_path.mkdir(parents=True)
        (worktree_path / ".git").write_text("gitdir: /some/path/.git/worktrees/foo")

        result = run_workmux_command(
            env,
            workmux_exe_path,
            repo_path,
            f"add {branch_name}",
            expect_fail=True,
        )

        assert "contains a .git resource" in result.stderr
        assert "not registered" in result.stderr

    def test_add_fails_for_registered_worktree(
        self, mux_server, workmux_exe_path, repo_path
    ):
        """
        Verifies that `workmux add` still fails properly when the directory
        is a registered git worktree (not an orphan).
        """
        env = mux_server
        branch_name = "feature-registered"

        write_workmux_config(repo_path)

        add_branch_and_get_worktree(env, workmux_exe_path, repo_path, branch_name)

        result = run_workmux_command(
            env,
            workmux_exe_path,
            repo_path,
            f"add {branch_name}",
            expect_fail=True,
        )

        assert "already exists" in result.stderr

    def test_add_after_remove_with_orphan_recreation(
        self, mux_server, workmux_exe_path, repo_path
    ):
        """
        End-to-end test: create worktree, remove it, simulate orphan recreation,
        then verify add succeeds again.
        """
        env = mux_server
        branch_name = "feature-full-cycle"

        write_workmux_config(repo_path)

        worktree_path = add_branch_and_get_worktree(
            env, workmux_exe_path, repo_path, branch_name
        )
        assert worktree_path.is_dir()

        run_workmux_remove(env, workmux_exe_path, repo_path, branch_name, force=True)

        assert not worktree_path.exists()

        orphan_dir = worktree_path / "node_modules" / ".cache"
        orphan_dir.mkdir(parents=True)
        (orphan_dir / "cache.json").write_text("{}")

        assert worktree_path.exists()
        result = env.run_command(["git", "worktree", "list"], cwd=repo_path)
        assert str(worktree_path) not in result.stdout

        new_worktree_path = add_branch_and_get_worktree(
            env, workmux_exe_path, repo_path, branch_name
        )

        assert new_worktree_path.is_dir()
        assert (new_worktree_path / ".git").exists()

        assert not (new_worktree_path / "node_modules").exists()
