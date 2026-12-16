---
title: "Configuration"
description: Customize dashboard commands and layout
---

The dashboard can be customized in your `.workmux.yaml`:

```yaml
dashboard:
  commit: "Commit staged changes with a descriptive message"
  merge: "!workmux merge"
  layout: stacked
  preview_size: 60
  agent_columns:
    [number, project, worktree, git, pr, window, status, time, title]
  worktree_columns: [number, project, worktree, git, pr, mux, age, agent]
  input_exit_key: Esc
  worktrees_tab: true
  usage_interval: 60
```

The `commit` and `merge` values are text sent to the agent's pane. Use the `!` prefix to run shell commands (supported by Claude, Gemini, and other agents).

## Defaults

| Option               | Default value                                                        | Description                                                                   |
| -------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------------------- |
| `commit`             | `Commit staged changes with a descriptive message`                   | Natural language prompt                                                       |
| `merge`              | `!workmux merge`                                                     | Shell command via agent                                                       |
| `layout`             | `stacked`                                                            | `stacked` (table above preview) or `side_by_side` (preview left, table right) |
| `preview_size`       | `60`                                                                 | Preview height or width as percentage (10-90)                                 |
| `agent_columns`      | `[number, project, worktree, machine, git, pr, status, time, title]` | Agents table columns, in display order                                        |
| `worktree_columns`   | `[number, project, worktree, git, pr, mux, age, agent]`              | Worktree table columns, in display order                                      |
| `usage_command`      | unset                                                                | Shell command whose output replaces the built-in Usage tab view               |
| `usage_interval`     | `60`                                                                 | Seconds between Usage tab refreshes (minimum 5)                               |
| `usage_timeout`      | `10`                                                                 | Seconds before a run is killed (60 for the built-in view)                     |
| `usage_block_at_pct` | `80`                                                                 | Used percentage at which the built-in view marks a quota pool as blocked      |
| `worktrees_tab`      | `true`                                                               | Show the Worktrees tab; `false` hides it                                      |
| `resurrect_interval` | `5`                                                                  | Seconds between checks for recoverable agents (minimum 1)                     |
| `input_exit_key`     | `Esc`                                                                | Key to exit input mode (`Esc` or `Ctrl+<letter>`)                             |

## Usage tab

When [toktop](https://github.com/KKogaa/toktop) is on your `PATH`, the dashboard adds a **Usage** tab after **Agents** and **Worktrees** that shows your AI quotas. A summary at the top names the pools that are free and those that are blocked, with the next unblock or reset. Below it, each harness and quota pool gets one gauge per window (5h, weekly, monthly) with the share used, a `│` marker at the block threshold, and the reset time with a countdown.

Each pool carries a status taken from its worst window:

| Status      | Meaning                                                                                |
| ----------- | -------------------------------------------------------------------------------------- |
| `✓ free`    | Every window is below the warning level                                                |
| `! tight`   | A window is within 10 points of `usage_block_at_pct`, or will run out before it resets |
| `✗ blocked` | A window has reached `usage_block_at_pct` (default 80)                                 |
| `? stale`   | The data is old; the pool is not counted as free                                       |
| `? unknown` | No window has a reading                                                                |

A window that will fill up before it resets, at its average rate so far, shows `runs out ~` and the time; this is projected once 10% of the window has passed, and `on track` is only shown after that. Disabled or unknown windows are noted on the pool's title line. Panels narrower than 94 columns drop the reset clock and the `on track` note.

The view reads `toktop quota --json`: cached data (`--offline`) when the dashboard opens, then a fresh run every `usage_interval` seconds. toktop decides when to query each vendor again.

To show the output of your own command instead, set `usage_command`:

```yaml
dashboard:
  usage_command: my-quota-report
  usage_interval: 60
  usage_timeout: 10
```

An explicit `usage_command` takes priority over the built-in view, so remove `usage_command: toktop quota` to get the gauges. Set `usage_command: ""` to hide the tab. When `usage_command` is unset and `toktop` is not installed, the Usage tab is hidden and `Tab` toggles between Agents and Worktrees as usual.

The command runs through `sh -c` on a background thread, at most once at a time, and never blocks the dashboard. A run is killed after `usage_timeout` seconds (default 10, or 60 for the built-in view). Full multi-line stdout is rendered in a scrollable panel with ANSI colors preserved (`j`/`k`, arrows, `PgUp`/`PgDn`, `Ctrl+u`/`Ctrl+d`, or mouse wheel). Press `r` on the Usage tab to refresh immediately. The panel header shows when the last run succeeded; if a refresh fails, times out, or prints nothing, the error is shown without dropping the last good output. Project configuration overrides the global settings.

The older `status_command`, `status_interval`, and `status_timeout` options are deprecated and kept as fallbacks for the Usage tab when the corresponding `usage_*` keys are unset.

## Costs tab

Set the top-level `costs.command` to show token usage and estimated costs for recorded agent runs. The command must print the `toktop cost --json` schema:

```yaml
costs:
  command: toktop cost --json
  interval: 60
  timeout: 10
  output_limit_bytes: 4194304
  stderr_limit_bytes: 4096
  poll_interval_ms: 10
```

The **Costs** tab appears after the other enabled dashboard tabs. Runs are recorded in the workmux state directory and remain available after their worktrees are removed. The configured command runs in the background with the `timeout` limit, so a slow or failing command does not block the dashboard. `output_limit_bytes`, `stderr_limit_bytes`, and `poll_interval_ms` bound output capture and process polling; their defaults are shown above. Press `r` to refresh, `g` to cycle between runs and totals by task, project, agent, model, or effort, and `w` to cycle the 24-hour, 7-day, 30-day, and all-time windows. Select a row to see its subagent breakdown in the preview.

Unknown model pricing is shown as `n/a`; missing usage is shown as zero tokens. See the [`costs` command reference](/reference/commands/costs/) for CLI output and options.

## Hiding the Worktrees tab

Set `worktrees_tab: false` to hide the Worktrees tab. The tab header and the `Tab` footer hint no longer list it, `Tab` and mouse clicks skip it, and the dashboard always starts on Agents. `Tab` still cycles through the Usage and Costs tabs when they are enabled. Project configuration overrides the global setting.

```yaml
dashboard:
  worktrees_tab: false
```

## Input mode exit key

`input_exit_key` accepts `Esc` (the default) or `Ctrl+<letter>` (`a`–`z`), case-insensitively. For example, to exit input mode with `Ctrl+q` and send `Esc` to the agent:

```yaml
dashboard:
  input_exit_key: Ctrl+q
```

The exit key is consumed by the dashboard, not sent to the agent. Escape bindings in other dashboard modes are unchanged. Project configuration overrides the global setting.

Choose a key your terminal delivers distinctly. Some Ctrl-letter keys are indistinguishable from Tab, Enter, or Backspace, and terminal flow control can intercept `Ctrl+q` or `Ctrl+s`.

## Columns

`agent_columns` sets which columns the agents table shows and in what order. For example, to read the title first and keep the elapsed time out of the way:

```yaml
dashboard:
  agent_columns:
    [number, window, status, title, project, worktree, git, pr, time]
```

| Column      | Content                                           |
| ----------- | ------------------------------------------------- |
| `number`    | Select key of the row, shown under the `#` header |
| `project`   | Project name                                      |
| `worktree`  | Worktree name, with a pane number when it splits  |
| `machine`   | Remote server the agent runs on, or `local`       |
| `git`       | Branch state, staged and unstaged changes         |
| `pr`        | Pull request number and check status              |
| `pr_title`  | Pull request title                                |
| `pr_issues` | Issues closed by the pull request                 |
| `window`    | Multiplexer window index                          |
| `label`     | Label passed with `workmux add --label`           |
| `status`    | Agent status icons                                |
| `time`      | Time since the last status change                 |
| `title`     | Agent session title                               |
| `prompt`    | Latest prompt you sent to the agent               |

A column left out of the list is not rendered, so `agent_columns: [worktree, status, title]` gives a table of just those three. Repeating a column has no effect, and an empty list falls back to the default order.

Dropping `number` hides the select key, and `1`-`9` still select the first nine rows. The `pr` column appears only while at least one agent has a pull request or checks to report, wherever it is placed in the list. The `label` column shows the text given to `workmux add --label` (cut with `…` at 32 characters) and, like `pr`, appears only while at least one agent has a label. Likewise, `machine` appears only while the table lists at least one [remote agent](/guide/remote/), showing the remote's name from `remotes:` and `local` for agents on this machine. The opt-in `pr_title` and `pr_issues` columns stay visible and leave the cell blank when the branch has no pull request or closing issues. `pr_issues` uses GitHub's closing issue references, not arbitrary issue mentions in pull request text. Same-repository issues appear as `#123`; cross-repository issues include the repository, such as `owner/repo#123`. The opt-in `window` column shows the tmux window index used by `prefix + <n>`; backends without window indexes leave the cell blank. A trailing `title`, `prompt`, `pr_title`, or `pr_issues` takes the width left over by the other columns; anywhere else it sizes to its content, and the leftover width sits at the right edge of the table.

#### Prompt column

The opt-in `prompt` column shows the last prompt you sent to each agent, on one line and cut with `…` to fit. Status hooks store the prompt only while the `prompt` column or a [`{prompt}` sidebar token](/guide/sidebar/customization/#tokens) is configured, evaluated with the agent's project configuration. Removing both stops capture, and each agent's stored prompt is deleted at its next status update.

Prompts come from Claude Code, Codex, Gemini CLI, Copilot CLI, Grok, OpenCode, pi, and oh-my-pi. Prompts sent to subagents and messages the agent injects itself are ignored. A prompt with no text, such as an image alone, keeps the previous prompt. A prompt passed when the agent starts, such as `workmux add -p`, may not be shown until you send the next one. OpenCode, pi, and oh-my-pi report prompts once `workmux setup` updates their status plugin.

### Worktree columns

`worktree_columns` controls the Worktrees tab independently of `agent_columns`. To hide Git status and give the other columns more room:

```yaml
dashboard:
  worktree_columns: [number, project, worktree, pr, mux, age, agent]
```

| Column      | Content                                           |
| ----------- | ------------------------------------------------- |
| `number`    | Select key of the row, shown under the `#` header |
| `project`   | Project name                                      |
| `worktree`  | Worktree name, with the branch when different     |
| `git`       | Branch state and uncommitted changes              |
| `pr`        | Pull request number and check status              |
| `pr_title`  | Pull request title                                |
| `pr_issues` | Issues closed by the pull request                 |
| `mux`       | Whether a multiplexer window is open              |
| `age`       | Time since worktree creation                      |
| `agent`     | Agent status summary                              |

The list sets display order; omitted columns are hidden and duplicates are ignored. An absent or empty list uses the default order. Project configuration overrides the global list, and an explicit empty project list resets it to defaults.

A trailing `agent`, `pr_title`, or `pr_issues` fills the remaining width. Elsewhere it sizes to its content, leaving extra space at the right edge. The `pr` column is hidden until a worktree has a pull request or checks, except when it is the only configured column: like the agents table, it stays visible to avoid an empty table. The opt-in PR metadata columns use the same closing-reference and blank-cell behavior as the Agents table.

Hiding `number` does not disable selecting with `1`-`9`. Hiding `git` does not disable Git status updates or remove the selected worktree's Git details from the preview.

## Layout

The default `stacked` layout places the table above the preview. To give the preview the full content height, with the table on the right:

```yaml
dashboard:
  layout: side_by_side
```

The layout applies to both the Agents and Worktrees tabs. The tab header and footer remain above and below the content. Backends without preview support show only the table regardless of this setting.

Side-by-side leaves less width for each pane. On narrow terminals, use the stacked layout or reduce the table's configured columns. Captured agent output is clipped to the preview width, not rewrapped.

## Preview size

The `preview_size` option controls the preview as a percentage of the content area: height in `stacked` layout, width in `side_by_side` layout. A higher value means more space for the preview and less for the table.

You can also adjust the preview size interactively with `+`/`-` keys. These adjustments persist across dashboard sessions in the workmux state directory.

The CLI flag `--preview-size` (`-P`) overrides both the config and saved preference for that session.

## Examples

```yaml
# Use Claude skill for merge (see skills guide)
dashboard:
  merge: "/merge"

# Custom shell commands
dashboard:
  merge: "!workmux merge --rebase --notification"

# Natural language prompts
dashboard:
  commit: "Create a commit with a conventional commit message"
  merge: "Rebase onto main and run workmux merge"
```

## Using skills

For complex workflows, [skills](/guide/skills/) are more powerful than simple prompts or shell commands. A skill can encode detailed, multi-step instructions that the agent follows intelligently.

```yaml
dashboard:
  merge: "/merge"
```

See the [skills guide](/guide/skills/) for the `/merge` skill you can copy.
