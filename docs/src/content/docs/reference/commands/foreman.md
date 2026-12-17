---
title: "foreman"
description: A supervisor loop with a durable record and decision log
---

Runs a loop for the current repository in a tmux window named `foreman`. It wakes every `foreman.cycle_interval`, starting at once. A cycle only logs `tick`; it does not dispatch work yet.

```bash
workmux foreman start --objective "clear the P0 backlog"
workmux foreman status
workmux foreman pause
workmux foreman resume
workmux foreman stop
```

## Commands

| Command  | Description                                                                              |
| -------- | ---------------------------------------------------------------------------------------- |
| `start`  | Open the window and run the loop. `--objective` is required the first time               |
| `status` | Show the state, objective, cycle, window, state directory and last 5 decisions           |
| `pause`  | Run no more cycles after the current one. Orchestrators keep running                     |
| `resume` | Undo `pause`                                                                             |
| `stop`   | End the loop at the next cycle boundary and close its window. Orchestrators keep running |

`start` refuses when the loop is already running, when [`codemaxxing audit`](/guide/configuration/) finds an exposed item that is not accepted, or when the state directory is not writable.

If the loop crashes or its window is closed, `status` says the loop is not running. Run `start` again: it keeps the loop id, objective and cycle count, and a paused loop stays paused. The same applies after `stop`, except that the loop runs again.

## Configuration

```yaml
foreman:
  cycle_interval: 10m # seconds, or a duration such as 90s, 10m, 1h
  boundary_poll: 1s # how often a sleeping loop looks for pause and stop
  handover_timeout: 10s # how long start and stop wait for the loop process
```

`start` records `cycle_interval` and `boundary_poll`, so a change to them applies at the next `start` of a loop that is not running.

## Notifications

With [ntfy](/guide/configuration/#push-notifications-with-ntfy) configured, list the foreman events you want pushed. None is sent by default.

```yaml
# ~/.config/workmux/config.yaml
notifications:
  ntfy:
    url: https://ntfy.sh/your-private-topic
    events:
      - foreman-parked
      - foreman-paused # also a policy `pause_until`
      - foreman-idle
      - foreman-stopped
      - foreman-digest
foreman:
  digest_at: "07:30" # local time
```

A push names the repository, the item when there is one, and the reason. A window runs from one `digest_at` to the next: the same event for the same item is pushed once per window.

When `digest_at` passes, the digest covers the window that just ended: cycles run, parked items with their reasons, errors, and the quota the policy stored as `policy_state.quota`. After a night with no dispatch it starts with why nothing ran. Merged pull requests and items that need a yes read `not recorded`, because the record and log do not carry policy outcomes yet.

The loop process sends the pushes, so nothing is sent while it is not running; a digest or event missed this way goes out when the loop runs again. A failed push is logged and not retried. `start` the loop again after changing these settings.

## State files

One directory per repository, under `$XDG_STATE_HOME/workmux/foreman/` (default `~/.local/state/workmux/foreman/`). `status` prints its path.

### `record.json`

Replaced atomically on every change.

| Field           | Type           | Description                                                            |
| --------------- | -------------- | ---------------------------------------------------------------------- |
| `v`             | number         | Schema version, `1`                                                    |
| `loop_id`       | string         | UUID, kept across restarts                                             |
| `repo`          | string         | Main worktree path                                                     |
| `objective`     | string         | From `--objective`                                                     |
| `config`        | object         | Snapshot taken by `start`: `cycle_interval_secs`, `boundary_poll_secs` |
| `cycle`         | number         | Cycles run so far                                                      |
| `state`         | string         | `running`, `paused` or `stopped`                                       |
| `paused_at`     | string or null | RFC 3339 time of the pause                                             |
| `started_at`    | string         | RFC 3339 time of the first `start`                                     |
| `updated_at`    | string         | RFC 3339 time of the last decision                                     |
| `last_decision` | object or null | The last log line                                                      |
| `window`        | object or null | `name`, `session`, `pane_id`                                           |
| `policy_state`  | object         | Reserved for the dispatch policy; empty                                |
| `attempts`      | object         | Reserved: attempts per item (`owner/repo#n`); empty                    |
| `parked`        | array          | Reserved: parked items (`owner/repo#n`); empty                         |

`state` does not say whether the process is alive; the loop holds a lock on `loop.lock` in the same directory for as long as it runs.

### `decisions.jsonl`

Append-only, one JSON object per line. Each cycle adds exactly one line, and `start`, `resume`, `pause` and `stop` add one each. Lines are never rewritten. Skip a line that does not parse: a crash can leave one incomplete.

```json
{
  "time": "2026-01-01T12:00:00Z",
  "cycle": 1,
  "state": "running",
  "action": "tick",
  "item": null,
  "reason": "no policy configured"
}
```

| Field    | Description                          |
| -------- | ------------------------------------ |
| `time`   | RFC 3339, UTC                        |
| `cycle`  | Cycle number at the time of the line |
| `state`  | State after the decision             |
| `action` | See below                            |
| `item`   | Work item (`owner/repo#n`) or `null` |
| `reason` | Short text                           |

Actions: `start` (also used by `resume`), `tick`, `dispatch`, `idle`, `pause_until`, `outside-window`, `at-cap`, `policy-error`, `parked`, `revived`, `paused`, `stopped`. This version writes `start`, `tick`, `paused` and `stopped`.
