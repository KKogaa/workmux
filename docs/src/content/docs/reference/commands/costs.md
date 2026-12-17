---
title: "costs"
description: Show recorded agent runs and token/cost totals
---

Lists recorded agent runs with token usage and estimated costs, or groups totals by task, project, agent, model, or effort.

```bash
workmux costs [--by run|task|project|agent|model|effort] [--window 30d] [--json] [--foreman [LOOP_ID]]
```

## Options

| Flag                | Description                                                                     |
| ------------------- | ------------------------------------------------------------------------------- |
| `--by <dimension>`  | Group rows by `run` (default), `task`, `project`, `agent`, `model`, or `effort` |
| `--window <window>` | Select `5h`, `24h`, `7d`, `30d` (default), or `all`                             |
| `--json`            | Print machine-readable output                                                   |
| `--foreman [id]`    | Only the runs under a foreman loop: this repository's, or the loop `id`         |

Agent runs are recorded when workmux creates a worktree and retained in the workmux state directory after the worktree is removed. A run whose worktree is deleted by other means is ended the next time the ledger is read, and marked `end_source: "reconciled"`. When `costs.command` is configured, workmux runs it to retrieve usage and cost data and joins entries to runs by working directory and, when available, activity timestamps.

## Foreman loops

Each orchestrator that [foreman](/reference/commands/foreman/) dispatches is recorded as a run whose `parent_run_id` is the loop's id (`loop_id` in the foreman record). Runs created from inside it, or from inside their workers, chain under it. Runs started by hand have no loop.

`workmux costs --foreman` lists and totals the runs under this repository's loop, over the selected `--window`:

```bash
workmux costs --foreman --window all
```

An orchestrator runs in the main checkout, so other sessions there while its run is open are charged to it. Its run ends when foreman finds it done or gone, or records its item as merged or failed.

## Cost source

Configure a compatible cost source in `.workmux.yaml` or the global config:

```yaml
costs:
  command: toktop cost --json
  interval: 60
  timeout: 10
  output_limit_bytes: 4194304
  stderr_limit_bytes: 4096
  poll_interval_ms: 10
```

The cost command must print a JSON object with `schema_version: 1` and an `entries` array. Each entry has a canonical `cwd` and may include `harness`, `model`, `subagent`, `sessions`, `first_at`, `last_at`, token counts (`input`, `output`, `cache_read`, `cache_write`), and `cost_usd`. Unknown fields are ignored. Entries with unknown model prices have a null `cost_usd` and are reported as `n/a`, not as zero.

When workmux removes a worktree and `costs.command` is configured for that repository, it runs the command with window `all` and writes the usage of each run in the worktree to its ledger row: `input`, `output`, `cache_read`, `cache_write`, `cost_usd` and `price_known`. `price_known` is false when any model in the run has no price; `cost_usd` then holds only the priced part, and is absent if nothing was priced. All these fields are absent for older runs, for worktrees workmux did not remove, when the command fails or reports nothing for the run, and when an entry could belong to more than one run. The recorded usage is shown when the cost command no longer reports the run.

When an entry could match more than one run in a reused worktree, it is kept unassigned instead of being charged to an arbitrary run. Unassigned usage is included in the overall totals and exposed separately in JSON output.

Without a configured cost source, the Costs dashboard tab is hidden. The CLI still lists recorded runs, with zero tokens and `n/a` costs until a source is configured.

The JSON output includes the selected `by` and `window`, total runs, token totals, `total_cost_usd`, whether any prices are unknown, a separate `unassigned` aggregate, and the result rows. For example:

```bash
workmux costs --by agent --window 7d --json
```
