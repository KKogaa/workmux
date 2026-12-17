---
title: "workmux orchestrator"
description: Start, focus and kill interactive orchestrator sessions, several at once if you want
---

Start an interactive fleet orchestrator session in the current directory with no worktree or branch, or focus the existing orchestrator window if its agent is still running.

## Usage

```bash
workmux orchestrator [options]
workmux orchestrator kill [NAME]
```

## Options

| Flag               | Description                                                                        |
| ------------------ | ---------------------------------------------------------------------------------- |
| `--harness <NAME>` | Harness from `orchestrator.harnesses` (default: `orchestrator.default.harness`)    |
| `--model <MODEL>`  | Model passed to the harness (default: `orchestrator.default.model` or first model) |
| `--effort <LEVEL>` | Effort level when the harness sets `effort_flag` (default: `high`)                 |
| `--dir <PATH>`     | Working directory for the tmux window (default: current directory)                 |
| `--new`            | Start another orchestrator even if one is running                                  |
| `--name <NAME>`    | Focus or start the orchestrator in window `<window_name>-<NAME>`                   |
| `--codemaxxing`    | Enable codemaxxing for this orchestrator and every agent it adds                   |
| `--dry-run`        | Print the window it would focus or create, and the command, without changing tmux  |

## Behavior

- An orchestrator is running when a window of the current session is named `orchestrator.window_name` (default: `orchestrator`) or `<window_name>-<something>` and its foreground command is not a shell. An agent that exited back to a shell does not count, and split panes count once.
- With none running, `workmux orchestrator` starts one. With one running, it focuses it. With several, it focuses the newest and lists the others.
- `--new` starts another one in the first free window of `orchestrator`, `orchestrator-2`, `orchestrator-3`, and so on.
- `--name <NAME>` focuses the orchestrator in `orchestrator-<NAME>`, or starts it there. Names use letters, digits, `-` and `_`.
- A new window is created in the current session with `@workmux_token` set (so `track_agents: workmux-only` shows it), an `@workmux_orchestrator` id, and `@workmux_label` set to `orchestrator · <harness>/<model>` (the window name replaces `orchestrator` for the others).
- From `workmux dashboard`, `n` opens the 3-step picker modal (`harness` -> `model` -> `effort`) when none is running (press `Tab` in any step to toggle codemaxxing). Otherwise it lists the running orchestrators, plus "New orchestrator". Either way the dashboard stays open in input mode on the orchestrator, and your tmux client is not switched.

## Killing an orchestrator

```bash
workmux orchestrator kill                    # the only running orchestrator
workmux orchestrator kill orchestrator-2     # by window name
workmux orchestrator kill docs               # by the --name it was started with
```

`kill` closes the orchestrator's window, deletes the agent state of its panes and records the end of its run. The agents it added keep running. `NAME` is matched as a window name first, then as a `--name` value. Without `NAME` it kills the only running orchestrator, and fails with the list of names when several are running. It looks at the windows of the current tmux session.

In `workmux dashboard`, `X` on an orchestrator's row does the same after asking.

## Idle orchestrators

An orchestrator whose turn ended shows as **idle** (`status_icons.idle`, default 💤) instead of done in the dashboard, the sidebar and the `workmux status` table. Its stored status stays `done`, so `workmux status --json`, `workmux wait` and the tmux window icon are unchanged.

While a dashboard is open, an orchestrator that has been idle for `orchestrator.prune_after` (default `1h`) is killed the same way. Idle time counts from the latest status change of the orchestrator or any of its agents. An orchestrator is never pruned while it is working, waiting or check, while one of its agents is working or waiting, while its pane is the active one, or before it has reported a status. A `check` agent in the same window also protects it. Without a dashboard only the [foreman](/reference/commands/foreman/#orchestrator-lifecycle) prunes, and only the orchestrators it started. Nothing is pruned on a backend that cannot link agents to their orchestrator (only tmux can).

```yaml
# ~/.config/workmux/config.yaml
orchestrator:
  prune_after: 4h # "off" or 0 to keep idle orchestrators
```

## Codemaxxing

Pass `--codemaxxing` to launch the orchestrator with its harness's skip-permissions flag, unset secret-looking environment variables in its launch command (configured via `codemaxxing.env.deny` and `codemaxxing.env.allow` in `~/.config/workmux/config.yaml`), and mark its tmux window (`@workmux_orchestrator_codemaxxing`). Every agent added from that orchestrator (or from its workers) inherits codemaxxing regardless of each project's `.workmux.yaml`. If `--codemaxxing` focuses an already-running orchestrator, it enables inheritance for new agents without restarting the running orchestrator (running processes keep their existing environment until restarted). Running Claude agents in scope switch live through the `PermissionRequest` hook installed by `workmux setup --hooks`; other harnesses are reported as "restart to apply".

To toggle or inspect codemaxxing on a running orchestrator without launching a new one:

```bash
workmux codemaxxing on --orchestrator [NAME]
workmux codemaxxing off --orchestrator [NAME]
workmux codemaxxing status --orchestrator [NAME]
```

## Auditing what a worker inherits

`workmux codemaxxing audit` lists the secret-looking environment variables, CLI logins, ssh-agent keys and git push remotes a codemaxxed worker would inherit, and running Claude agents that codemaxxing was switched on for after launch, by name only. Each is `scrubbed` (unset by `codemaxxing.env`), `denied by policy` (a `codemaxxing.deny` rule makes the permission hook refuse the whole program, or every `git push`; this needs tmux, the hook installed and a Claude default agent) or `exposed`. It changes nothing and skips CLIs that aren't installed. The only check that uses the network is `gh auth status`.

```bash
workmux codemaxxing audit         # table
workmux codemaxxing audit --json  # {"items":[{"kind","name","status"}],"exposed":n}
```

It exits non-zero while anything is exposed and not listed in `codemaxxing.accept`, so scripts can gate on it. Entries are a finding's name or `kind:name`, read from the global config and the main worktree's `.workmux.yaml`:

```yaml
codemaxxing:
  enabled: true
  accept:
    - env:ANTHROPIC_API_KEY
```

## Agents belong to the orchestrator that added them

When `workmux add` runs inside an orchestrator window, the new window records that orchestrator as its parent. Agents added from one of those windows inherit it. The [dashboard](/guide/dashboard/#orchestrator-groups) lists each orchestrator followed by its own agents. Agents you start by hand, and worktrees closed and reopened with `workmux open`, have no orchestrator. Grouping needs the tmux backend.

## Examples

```bash
workmux orchestrator
workmux orchestrator --new
workmux orchestrator --name docs
workmux orchestrator --codemaxxing
workmux orchestrator --harness agy --model gemini-4-neon-high --effort medium
workmux orchestrator --harness opencode --dir ~/src/my-project
workmux orchestrator --dry-run
```
