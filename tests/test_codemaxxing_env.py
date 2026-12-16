"""Integration tests for codemaxxing environment scrubbing in tmux panes."""

from pathlib import Path
from typing import Any, cast

import pytest
import yaml

from .conftest import (
    MuxEnvironment,
    TmuxEnvironment,
    poll_until,
    run_workmux_add,
    run_workmux_command,
    write_workmux_config,
)

pytestmark = pytest.mark.tmux_only


def _write_global_yaml(env: TmuxEnvironment, data: dict[str, Any]) -> Path:
    config_path = env.home_path / ".config" / "workmux" / "config.yaml"
    config_path.parent.mkdir(parents=True, exist_ok=True)
    config_path.write_text(yaml.safe_dump(data))
    return config_path


def _wait_env_keys(out_file: Path) -> set[str]:
    assert poll_until(lambda: out_file.exists() and out_file.stat().st_size > 0), (
        f"Timed out waiting for env dump at {out_file}"
    )
    return {line.strip() for line in out_file.read_text().splitlines() if line.strip()}


def test_codemaxxing_add_scrubs_tmux_global_and_session_env(
    mux_server: MuxEnvironment, workmux_exe_path: Path, mux_repo_path: Path
):
    env = cast(TmuxEnvironment, mux_server)
    out_file = env.tmp_path / "add-scrub-env.txt"
    env.tmux(["set-environment", "-g", "FAKE_STRIPE_TOKEN", "fake-1"])
    env.tmux(["set-environment", "-g", "AWS_SECRET_ACCESS_KEY", "fake-2"])
    env.tmux(["set-environment", "-g", "ANTHROPIC_API_KEY", "fake-3"])
    env.tmux(["set-environment", "-g", "ORDINARY_KEEP_VAR", "fake-4"])
    env.tmux(["set-environment", "FAKE_SESSION_SECRET", "fake-5"])

    write_workmux_config(
        mux_repo_path,
        panes=[{"command": f"env | awk -F= '{{print $1}}' > {out_file}"}],
    )

    run_workmux_add(env, workmux_exe_path, mux_repo_path, "feat-scrub --codemaxxing")

    keys = _wait_env_keys(out_file)
    assert "FAKE_STRIPE_TOKEN" not in keys
    assert "AWS_SECRET_ACCESS_KEY" not in keys
    assert "FAKE_SESSION_SECRET" not in keys
    assert "ANTHROPIC_API_KEY" in keys
    assert "ORDINARY_KEEP_VAR" in keys


def test_non_codemaxxing_add_preserves_env(
    mux_server: MuxEnvironment, workmux_exe_path: Path, mux_repo_path: Path
):
    env = cast(TmuxEnvironment, mux_server)
    out_file = env.tmp_path / "add-plain-env.txt"
    env.tmux(["set-environment", "-g", "FAKE_STRIPE_TOKEN", "fake-1"])

    write_workmux_config(
        mux_repo_path,
        panes=[{"command": f"env | awk -F= '{{print $1}}' > {out_file}"}],
    )

    run_workmux_add(env, workmux_exe_path, mux_repo_path, "feat-plain")

    keys = _wait_env_keys(out_file)
    assert "FAKE_STRIPE_TOKEN" in keys


def test_codemaxxing_env_custom_allow_and_deny(
    mux_server: MuxEnvironment, workmux_exe_path: Path, mux_repo_path: Path
):
    env = cast(TmuxEnvironment, mux_server)
    out_file = env.tmp_path / "add-custom-env.txt"
    env.tmux(["set-environment", "-g", "CUSTOM_DROP", "fake-1"])
    env.tmux(["set-environment", "-g", "CUSTOM_KEEP", "fake-2"])
    env.tmux(["set-environment", "-g", "FAKE_STRIPE_TOKEN", "fake-3"])

    _write_global_yaml(
        env,
        {
            "codemaxxing": {
                "env": {
                    "deny": ["CUSTOM_*"],
                    "allow": ["CUSTOM_KEEP"],
                }
            }
        },
    )
    write_workmux_config(
        mux_repo_path,
        panes=[{"command": f"env | awk -F= '{{print $1}}' > {out_file}"}],
    )

    run_workmux_add(env, workmux_exe_path, mux_repo_path, "feat-custom --codemaxxing")

    keys = _wait_env_keys(out_file)
    assert "CUSTOM_DROP" not in keys
    assert "CUSTOM_KEEP" in keys
    assert "FAKE_STRIPE_TOKEN" in keys


def test_codemaxxing_orchestrator_scrubs_tmux_env_and_plain_preserves(
    mux_server: MuxEnvironment, workmux_exe_path: Path, mux_repo_path: Path
):
    env = cast(TmuxEnvironment, mux_server)
    scrub_out = env.tmp_path / "orch-scrub-env.txt"
    plain_out = env.tmp_path / "orch-plain-env.txt"

    bin_dir = env.tmp_path / "fake-bin"
    bin_dir.mkdir(exist_ok=True)
    fake_orch = bin_dir / "fake-orch"
    fake_orch.write_text(
        "#!/bin/sh\n"
        'out=""\n'
        'while [ "$#" -gt 0 ]; do\n'
        '  if [ "$1" = "--model" ]; then out="$2"; shift 2; else shift; fi\n'
        "done\n"
        "env | awk -F= '{print $1}' > \"$out\"\n"
        "sleep 5\n"
    )
    fake_orch.chmod(0o755)

    env.env["PATH"] = f"{bin_dir}:{env.env['PATH']}"
    env.tmux(["set-environment", "-g", "PATH", env.env["PATH"]])
    env.tmux(["set-environment", "-g", "FAKE_ORCH_TOKEN", "fake-1"])
    env.tmux(["set-environment", "-g", "AWS_ACCESS_KEY_ID", "fake-2"])
    env.tmux(["set-environment", "-g", "ANTHROPIC_API_KEY", "fake-3"])

    _write_global_yaml(
        env,
        {
            "orchestrator": {
                "harnesses": {
                    "fake": {
                        "command": "fake-orch",
                        "model_flag": "--model",
                        "models": [str(scrub_out)],
                    }
                }
            }
        },
    )

    run_workmux_command(
        env,
        workmux_exe_path,
        mux_repo_path,
        f"orchestrator --name scrub --codemaxxing --harness fake --model {scrub_out}",
    )
    scrub_keys = _wait_env_keys(scrub_out)
    assert "FAKE_ORCH_TOKEN" not in scrub_keys
    assert "AWS_ACCESS_KEY_ID" not in scrub_keys
    assert "ANTHROPIC_API_KEY" in scrub_keys

    run_workmux_command(
        env,
        workmux_exe_path,
        mux_repo_path,
        f"orchestrator --name plain --harness fake --model {plain_out}",
    )
    plain_keys = _wait_env_keys(plain_out)
    assert "FAKE_ORCH_TOKEN" in plain_keys
    assert "AWS_ACCESS_KEY_ID" in plain_keys
