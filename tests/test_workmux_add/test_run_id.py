"""Tests for --meta run_id / parent_run_id and the WORKMUX_RUN_ID agent variable."""

import json
import re
from pathlib import Path

from ..conftest import (
    FakeAgentInstaller,
    MuxEnvironment,
    get_worktree_path,
    poll_until_file_has_content,
    run_workmux_command,
    write_workmux_config,
)

RUN_ID = "6766d2a0-0123456789abcdef"
PARENT_RUN_ID = "6766d29f-fedcba9876543210"


def run_add(env, exe, repo, args, **kwargs):
    state = {"XDG_STATE_HOME": env.env["XDG_STATE_HOME"]}
    return run_workmux_command(
        env, exe, repo, f"add {args}", pre_run_env=state, **kwargs
    )


def ledger_rows(env):
    path = Path(env.env["XDG_STATE_HOME"]) / "workmux" / "runs.jsonl"
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line]


def install_env_recording_claude(installer: FakeAgentInstaller, repo: Path):
    installer.install(
        "claude",
        """#!/bin/sh
printf '%s %s' "$WORKMUX_RUN_ID" "$WORKMUX_HANDLE" > agent_env.txt
""",
    )
    write_workmux_config(repo, agent="claude", panes=[{"command": "<agent>"}])


def recorded_agent_env(repo: Path, branch: str) -> str:
    agent_env = get_worktree_path(repo, branch) / "agent_env.txt"
    assert poll_until_file_has_content(agent_env, timeout=10.0)
    return agent_env.read_text()


def test_meta_run_id_names_the_row_and_reaches_the_agent(
    mux_server: MuxEnvironment,
    workmux_exe_path: Path,
    mux_repo_path: Path,
    fake_agent_installer: FakeAgentInstaller,
):
    env = mux_server
    install_env_recording_claude(fake_agent_installer, mux_repo_path)

    run_add(
        env,
        workmux_exe_path,
        mux_repo_path,
        f"feature-run-id --meta run_id={RUN_ID} --meta parent_run_id={PARENT_RUN_ID}",
    )

    agent_env = recorded_agent_env(mux_repo_path, "feature-run-id")
    assert agent_env == f"{RUN_ID} feature-run-id"
    [row] = ledger_rows(env)
    assert row["id"] == RUN_ID
    assert row["parent_run_id"] == PARENT_RUN_ID


def test_generated_run_id_names_the_row_and_reaches_the_agent(
    mux_server: MuxEnvironment,
    workmux_exe_path: Path,
    mux_repo_path: Path,
    fake_agent_installer: FakeAgentInstaller,
):
    env = mux_server
    install_env_recording_claude(fake_agent_installer, mux_repo_path)

    run_add(env, workmux_exe_path, mux_repo_path, "feature-generated-id")

    agent_env = recorded_agent_env(mux_repo_path, "feature-generated-id")
    [row] = ledger_rows(env)
    assert re.fullmatch(r"[0-9a-f]+-[0-9a-f]{16}", row["id"])
    assert agent_env == f"{row['id']} feature-generated-id"


def test_invalid_or_used_run_id_creates_nothing(
    mux_server: MuxEnvironment,
    workmux_exe_path: Path,
    mux_repo_path: Path,
):
    env = mux_server
    write_workmux_config(mux_repo_path)
    run_add(env, workmux_exe_path, mux_repo_path, f"first --meta run_id={RUN_ID}")

    rejected = {
        "malformed": ("--meta run_id=nope", "Invalid --meta run_id"),
        "used": (f"--meta run_id={RUN_ID}", "already used"),
        "shared": (f"--meta run_id={PARENT_RUN_ID} --count 2", "single run"),
    }
    for branch, (args, message) in rejected.items():
        result = run_add(
            env,
            workmux_exe_path,
            mux_repo_path,
            f"{branch} {args}",
            expect_fail=True,
        )
        assert message in result.stderr

    worktrees = get_worktree_path(mux_repo_path, "first").parent
    assert [path.name for path in worktrees.iterdir()] == ["first"]
    assert [row["id"] for row in ledger_rows(env)] == [RUN_ID]
