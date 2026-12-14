---
title: "workmux orchestrator"
description: Focus a running orchestrator window or start a new interactive orchestrator session
---

Start an interactive fleet orchestrator session in the current directory with no worktree or branch, or focus the existing orchestrator window if its agent is still running.

## Usage

```bash
workmux orchestrator [options]
```

## Options

| Flag               | Description                                                                        |
| ------------------ | ---------------------------------------------------------------------------------- |
| `--harness <NAME>` | Harness from `orchestrator.harnesses` (default: `orchestrator.default.harness`)    |
| `--model <MODEL>`  | Model passed to the harness (default: `orchestrator.default.model` or first model) |
| `--effort <LEVEL>` | Effort level when the harness sets `effort_flag` (default: `high`)                 |
| `--dir <PATH>`     | Working directory for the tmux window (default: current directory)                 |
| `--dry-run`        | Print resolved window name, directory, harness status, and command without tmux    |

## Behavior

- If a window matching `orchestrator.window_name` (default: `orchestrator`) exists in the current session and its foreground command is not a shell, `workmux orchestrator` focuses that pane.
- If no such window exists, or the agent has exited back to a shell, a new tmux window is created in the current session with `@workmux_token` set (so `track_agents: workmux-only` shows it) and `@workmux_label` set to `orchestrator`.
- Triggering the same flow from `workmux dashboard` with `n` selects a running orchestrator, or opens the 3-step picker modal (`harness` -> `model` -> `effort`) and starts it in the background. Either way the dashboard stays open in input mode on the orchestrator, and your tmux client is not switched.

## Examples

```bash
workmux orchestrator
workmux orchestrator --harness agy --model gemini-4-neon-high --effort medium
workmux orchestrator --harness opencode --dir ~/src/my-project
workmux orchestrator --dry-run
```
