---
title: "foreman"
description: A supervisor loop with a durable record and decision log
---

Runs a loop for the current repository in a tmux window named `foreman`. It wakes every `foreman.cycle_interval`, starting at once. Each cycle asks a [policy command](#policy-command) what to do and enforces its answer.

```bash
workmux foreman start --objective "clear the P0 backlog"
workmux foreman --repo my-repo status
workmux foreman status
workmux foreman status --all
workmux foreman pause
workmux foreman resume
workmux foreman unpark owner/repo#123
workmux foreman unpark "ci:Build and test"
workmux foreman stop
workmux foreman watchdog
workmux foreman watchdog install
workmux foreman watchdog status
workmux foreman watchdog uninstall
```

## Commands

| Command                 | Description                                                                                                                                                                                                                                                                                                                                                       |
| ----------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `start`                 | Open the window and run the loop. `--objective` is required the first time                                                                                                                                                                                                                                                                                        |
| `status`                | Show the state, objective, cycle, window, state directory and last 5 decisions                                                                                                                                                                                                                                                                                    |
| `status --all [--json]` | One row per repo: state (`running`, `paused`, `stopped`, `dead` or `never started`), live window, cycle and last decision. A repo with live agents but no record is `never started` and flagged `orchestrator without foreman`; a record that says running with no loop process is `dead`. Prints `no foreman and no orchestrators` when there is nothing to show |
| `pause`                 | Run no more cycles after the current one. Orchestrators keep running                                                                                                                                                                                                                                                                                              |
| `resume`                | Undo `pause`                                                                                                                                                                                                                                                                                                                                                      |
| `unpark`                | Reset a [parked item](#circuit-breaker)'s attempts so that it can be dispatched again                                                                                                                                                                                                                                                                             |
| `stop`                  | End the loop at the next cycle boundary and close its window. Orchestrators keep running                                                                                                                                                                                                                                                                          |
| `watchdog`              | From outside tmux, restore the server if down and restart every foreman that should run                                                                                                                                                                                                                                                                           |
| `watchdog install`      | Write, enable and start the systemd user timer (`workmux-watchdog.{service,timer}`)                                                                                                                                                                                                                                                                               |
| `watchdog status`       | Show whether the timer is installed and enabled, last/next run, last result and linger                                                                                                                                                                                                                                                                            |
| `watchdog uninstall`    | Stop, disable and remove the systemd user timer and service units                                                                                                                                                                                                                                                                                                 |

The [dashboard](/guide/dashboard/#foreman) offers the same controls with `F`, including from outside a git repository via the repository picker. Its stop does not wait for the loop to end: the foreman row reads `stopping` meanwhile.

Pass `--repo <path|name>` to target a repository other than the current working directory. Use `workmux repos` to inspect and manage known and focused repositories:

```bash
workmux repos list [--focused] [--all] [--json]
workmux repos scan
workmux repos add <path>
workmux repos rm <path|name>
workmux repos focus <path|name>
workmux repos unfocus <path|name>
```

Configure discovery roots and pinned focus repositories in global config (`~/.config/workmux/config.yaml`; global-only, ignored in project `.workmux.yaml`):

```yaml
repos:
  roots:
    - ~/projects
  focus:
    - workmux
  max_depth: 3
```

`start` refuses when the loop is already running, when [`codemaxxing audit`](/guide/configuration/) finds an exposed item that is not accepted, or when the state directory is not writable.

If the loop crashes or its window is closed, `status` says the loop is not running. Run `start` again: it keeps the loop id, objective and cycle count, and a paused loop stays paused. The same applies after `stop`, except that the loop runs again.

Run `workmux foreman watchdog` from outside tmux to bring back a dead tmux server (via `workmux resurrect --all`) and any foreman whose record says `running` but whose loop or window is gone. It is a no-op when no foreman is `running`, sends an ntfy push only when it acts (and once per failure streak), and logs a `watchdog` decision only on loops it acted on. To keep a loop down, use `pause` or `stop`; closing its window is not enough.

On Linux with systemd user sessions, run `workmux foreman watchdog install` to schedule it automatically via `workmux-watchdog.service` (oneshot, with the current binary path and `PATH`) and `workmux-watchdog.timer`. When `foreman.watchdog_interval` is a whole number of minutes dividing 60 (1, 2, 3, 4, 5, 6, 10, 12, 15, 20, 30), the timer uses `OnCalendar=*:0/<N>` with `Persistent=true`; otherwise it uses `OnBootSec=<interval>` and `OnUnitActiveSec=<interval>`. Re-running `install` rewrites the units only when they change (for example after `PATH` or `watchdog_interval` changes) and reports `already installed` otherwise. If `loginctl` reports `Linger=no`, `install` warns that the timer will not run after a reboot until you log in and prints `loginctl enable-linger $USER`. On macOS or machines without a systemd user session, `install` exits non-zero and prints a cron example instead.

## Configuration

```yaml
foreman:
  window: "23:00-07:00" # local time, or always; global config only
  max_orchestrators: 1 # 0 is a dry run
  cycle_interval: 10m # seconds, or a duration such as 90s, 10m, 1h
  watchdog_interval: 5m # how often the systemd watchdog timer runs; global config only
  boundary_poll: 1s # how often a sleeping loop looks for pause and stop
  handover_timeout: 10s # how long start and stop wait for the loop process
  idle_after: 30m # an orchestrator idle this long with its item not merged is killed
  policy_command: fleet-route foreman-cycle # run with `sh -c` in the repository; global config only
  policy_timeout: 5m # the command is killed after this long
  breaker:
    max_attempts: 2 # failed attempts before an item is parked
    loop_failures: 3 # failed attempts in a row, with no merge, before foreman pauses
```

`start` records `cycle_interval` and `boundary_poll`, so a change to them applies at the next `start` of a loop that is not running. The loop reads `policy_command`, `policy_timeout` and `idle_after` when its process starts.

Dispatch uses the optional `harness`, `model` and `effort` returned by the policy command (falling back to the default `orchestrator` selection when omitted), always in codemaxxing mode.

### Run window

`window` (default `23:00-07:00`) is the local time of day in which cycles start. The start is inside the window and the end is not, and an end earlier than the start spans midnight. `always` turns the check off. Any other value, including equal start and end, is a config error that `start` shows.

A cycle that comes due outside the window does not run the policy command. Foreman logs one `outside-window` line per gap and runs the cycle when the window opens. Orchestrators that are still working when the window closes keep running; their outcomes are handled in the next cycle inside the window. Meanwhile foreman checks them every `cycle_interval`, so that `workmux costs` records when they end. Only the start of a cycle is checked, so a dispatch from a policy command that started just before the window closed still happens.

Only the global config sets `window`. The loop reads it when its process starts.

### Orchestrator cap

`max_orchestrators` (default 1) caps the orchestrators this loop runs at once. A project's `.workmux.yaml` can lower the global value but not raise it. The loop reads it every cycle, so a change needs no restart.

Only orchestrators the loop started count, and their tmux window carries `@workmux_foreman_loop` with the loop id. One counts for as long as its agent runs, also after its turn ended, until [foreman closes it](#orchestrator-lifecycle). Lowering the cap kills nothing.

At the cap, a `dispatch` answer is logged as `at-cap` and nothing is spawned; the item is not recorded as in flight. With `max_orchestrators: 0` the policy still runs, and each `dispatch` answer is logged as `would-dispatch` with its item and reason.

### Orchestrator lifecycle

Each cycle also looks after the orchestrators the loop started, with no dashboard open. It never revives or kills any other. Their workers keep running in every case.

- **Merged**: when the policy reports an item as merged, its orchestrator is closed and the item cleared. One reported as `failed` is closed too, once its turn ended.
- **Gone**: when the window of an item in flight is closed or its agent exited, a new orchestrator starts on the same item with a note that it is resuming. This logs `revived` and counts one failed attempt, unless the orchestrator was killed as [idle without a policy answer](#orchestrator-lifecycle) or was lost to a tmux server restart. A replacement that fails to launch logs `idle` with the error, counts one more failed attempt and is retried next cycle; once the item is [out of attempts](#circuit-breaker) it is parked. Parked items are not revived, and nothing is started during a `pause_until`, after a policy error or outside the run window. Idle orchestrators and leftovers are still closed then.
- **Idle**: an orchestrator whose item is not merged and that has been idle for `idle_after` (default `30m`) is killed. This logs `killed` with reason `idle`. When the policy answered in that cycle, the item leaves the in-flight list and counts one failed attempt. Outside the run window and after a policy error, foreman can't tell whether the item merged, so the kill counts no attempt and the item stays in flight: the next cycle with a policy answer clears it if it merged, and otherwise revives it (`revived`), also without counting an attempt. A `pause_until` answer revives nothing, so the item waits for a later cycle. An orchestrator with a busy worker, or in the focused pane, is not idle.
- **Leftovers**: other orchestrators of the loop, such as parked ones, are closed once idle for [`orchestrator.prune_after`](/reference/commands/orchestrator/).

After a tmux server restart or a reboot, no step is needed before the loop: an orchestrator recorded before the current server started is revived without counting a failed attempt. A replacement that fails to launch still counts one, and so does a later death on the new server. If foreman can't read the server start time, it counts the death as usual.

To get the old sessions back instead, run `workmux resurrect` before the loop. It keeps the loop's mark on the orchestrators it restores, and foreman picks them up.

## Circuit breaker

The breaker stops foreman from burning a night on work that goes nowhere. An attempt fails when the policy reports the item as `failed`, which includes a pull request closed without merging. A [dead orchestrator](#orchestrator-lifecycle), an idle one killed in a cycle where the policy answered, and a replacement that fails to launch count too.

- **An item out of attempts** (`breaker.max_attempts`, default 2): the next `dispatch` of it is refused (or, after a failed replacement launch, nothing more is tried), the item is parked and a `parked` line lists why each attempt failed.
- **A `gated` item** (the worker hit a hard stop or waits for a human) is parked at once. It stays in flight, so a later `merged` outcome clears it. Once its orchestrator's turn has ended, foreman closes it, which frees its [cap](#orchestrator-cap) slot; the item's workers keep running. A later `gated` report closes one that was still working.
- **A loop with no merges** (`breaker.loop_failures`, default 3): after that many failed attempts in a row, across items, foreman pauses itself and logs `paused` with reason `breaker`. A merge, `resume` of a paused loop, or `start` of a stopped one restarts the count.

A parked item is listed in the policy's stdin under `parked`. `workmux foreman unpark <item>` (quote an [item id](#item-ids) with spaces), or `unpark` in the policy's answer, resets its attempts and releases it if it was still in flight.
A project's `.workmux.yaml` can lower the two limits but not raise them. The loop reads them when its process starts.

## Policy command

Each cycle, foreman runs `foreman.policy_command` with one JSON object on stdin and reads one JSON object from stdout. This is contract version `1`.

### Item ids

| Form            | Work item                                                                                                                      |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `owner/repo#n`  | An issue or pull request                                                                                                       |
| `ci:<workflow>` | A red workflow on the default branch. The name is not empty, may contain spaces, has no leading or trailing space and one line |
| `alert:<n>`     | A code scanning alert. `n` is a positive integer without a sign or leading zero                                                |

Items are compared without regard to case. The `ci:` and `alert:` prefixes of a `dispatch` item must be lowercase.

### stdin

```json
{
  "v": 1,
  "loop_id": "<uuid>",
  "objective": "<text>",
  "repo": "<absolute path>",
  "cycle": 12,
  "orchestrators": [
    {
      "window": "orchestrator-foreman-11",
      "item": "owner/repo#123",
      "started_at": "2026-01-01T12:00:00Z",
      "state": "running",
      "harness": "claude",
      "model": "sonnet"
    }
  ],
  "in_flight": ["owner/repo#123"],
  "parked": ["owner/repo#99"],
  "attempts": { "owner/repo#123": 1 },
  "policy_state": {}
}
```

| Field           | Description                                                                                                                                                                                                                                                                                                            |
| --------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `orchestrators` | One per item in flight, then every other running orchestrator (started by hand, by another loop, or for an item already merged or failed) with an empty `item` and `started_at`. `state` is `running`, `done` (its turn ended) or `gone` (window or agent is gone). Includes optional `harness` and `model` when known |
| `in_flight`     | Items dispatched and not yet merged or failed                                                                                                                                                                                                                                                                          |
| `parked`        | Items that must not be dispatched                                                                                                                                                                                                                                                                                      |
| `attempts`      | Failed attempts per item                                                                                                                                                                                                                                                                                               |
| `policy_state`  | The object the policy last returned, or `{}`                                                                                                                                                                                                                                                                           |

### stdout

```json
{
  "v": 1,
  "action": "dispatch",
  "item": "owner/repo#123",
  "prompt": "<orchestrator prompt>",
  "harness": "opencode",
  "model": "zai-coding-plan/glm-5.4",
  "reason": "board: P0 S #123",
  "outcomes": [
    { "item": "owner/repo#7", "result": "merged", "detail": "PR #8" }
  ],
  "unpark": ["owner/repo#99"],
  "policy_state": {}
}
```

| Field          | Description                                                                                                             |
| -------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `v`            | `1`                                                                                                                     |
| `action`       | `dispatch`, `idle` or `pause_until`                                                                                     |
| `reason`       | Required for every action; logged                                                                                       |
| `item`         | `dispatch` only: an [item id](#item-ids)                                                                                |
| `prompt`       | `dispatch` only: the orchestrator's first prompt                                                                        |
| `harness`      | Optional (`dispatch` and `idle`): harness to launch or revive with (`claude-code` maps to `claude`)                     |
| `model`        | Optional (`dispatch` and `idle`): model to launch or revive with                                                        |
| `effort`       | Optional (`dispatch` and `idle`): effort level; when `harness` is set and `effort` is omitted, no effort flag is passed |
| `until`        | `pause_until` only: ISO 8601 time with an offset                                                                        |
| `outcomes`     | Optional. `result` is `merged`, `failed` or `gated`; `detail` is short text                                             |
| `unpark`       | Optional. Items to remove from `parked` and reset their attempts                                                        |
| `policy_state` | Optional object, stored as is and sent back on the next cycle                                                           |

#### Quota in the web panel

The web panel's foreman card shows `policy_state.quota` when it has this shape: one object per harness or pool, each with one object per window (`5h`, `weekly`):

```json
{
  "claude-code": {
    "5h": {
      "used_pct": 40,
      "resets_at": "2026-12-20T15:00:00Z",
      "ceiling_pct": 60,
      "fetched_at": "2026-12-20T11:55:00Z"
    }
  },
  "copilot": null
}
```

`used_pct` (or `baseline_pct`) and `resets_at` give the bar and the reset time. `ceiling_pct` is the foreman's cap: a window at or over it marks the harness "skipped by router" until it resets, and without it the panel shows no cap and never marks the window over. `fetched_at` is when the quota was read; the panel says how old it is once that passes 15 minutes. A harness stored as `null` or with no windows shows "no quota reading". When every harness is over its cap the panel shows "all harnesses over cap until" the earliest reset at the top.

Foreman applies `outcomes`, `unpark` and `policy_state` first, then the action:

- `merged` clears the item and its attempts. `failed` clears the item and adds an attempt. `gated` keeps it in flight and parks it.
- `dispatch` starts an orchestrator in a window named `orchestrator-foreman-<cycle>`. It is refused, and logged as `idle`, when the item is in flight or parked, or foreman was paused while the command ran or by the [breaker](#circuit-breaker). An item out of attempts is logged as `parked` instead.
- `pause_until` stops the cycles until that time. `status` shows `paused by policy until ...`, and `resume` ends the pause early. A time already past waits the normal interval.

### Errors

A non-zero exit, a timeout, or an answer that does not match this contract dispatches nothing and logs `policy-error` with the last lines of stderr. The next cycle waits 2, then 4 intervals. After 3 errors in a row foreman pauses itself until `resume`. A command that cannot answer (unknown `v`, a failing dependency) should exit non-zero and print nothing on stdout. Never print secrets: stderr goes into the log.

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

A push names the repository, the item when there is one, and the reason. The same event for the same item is pushed once between one `digest_at` and the next.

When `digest_at` passes, the digest covers the [run window](#run-window) that ended last, including what its last cycle logged after it closed. With `window: always` it covers the time since the previous `digest_at`. It lists: cycles run, dry-run picks (`would-dispatch` lines), parked items with their reasons, errors, and the quota the policy stored as `policy_state.quota`. After a night with no dispatch it starts with why nothing ran. Merged pull requests and items that need a yes come from the policy's [outcomes](#policy-command): the items last reported `merged` or `gated`, each with its `detail`.

The loop process sends the pushes, so nothing is sent while it is not running; a digest or event missed this way goes out when the loop runs again. A failed push is logged and not retried. `start` the loop again after changing these settings.

## State files

One directory per repository, under `$XDG_STATE_HOME/workmux/foreman/` (default `~/.local/state/workmux/foreman/`). `status` prints its path.

### `record.json`

Replaced atomically on every change.

| Field                   | Type           | Description                                                                                                                                                                              |
| ----------------------- | -------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `v`                     | number         | Schema version, `1`                                                                                                                                                                      |
| `loop_id`               | string         | UUID, kept across restarts                                                                                                                                                               |
| `repo`                  | string         | Main worktree path                                                                                                                                                                       |
| `objective`             | string         | From `--objective`                                                                                                                                                                       |
| `config`                | object         | `cycle_interval_secs`, `boundary_poll_secs`, taken by `start`; `max_orchestrators`, refreshed each cycle                                                                                 |
| `cycle`                 | number         | Cycles run so far                                                                                                                                                                        |
| `state`                 | string         | `running`, `paused` or `stopped`                                                                                                                                                         |
| `paused_at`             | string or null | RFC 3339 time of the pause                                                                                                                                                               |
| `started_at`            | string         | RFC 3339 time of the first `start`                                                                                                                                                       |
| `updated_at`            | string         | RFC 3339 time of the last decision                                                                                                                                                       |
| `last_decision`         | object or null | The last log line                                                                                                                                                                        |
| `window`                | object or null | `name`, `session`, `pane_id`                                                                                                                                                             |
| `policy_state`          | object         | Last state returned by the policy command                                                                                                                                                |
| `attempts`              | object         | Failed attempts per item id                                                                                                                                                              |
| `parked`                | array          | Parked item ids                                                                                                                                                                          |
| `in_flight`             | array          | `item`, `window`, `pane_id`, `started_at` per dispatched item, and `restored_at`: set by foreman when it finds a restored orchestrator (`workmux resurrect`) after a tmux server restart |
| `paused_until`          | object or null | `until` and `reason` of a policy pause                                                                                                                                                   |
| `logged_window_opening` | string or null | Local time the window opens, while it is closed                                                                                                                                          |
| `policy_errors`         | number         | Policy errors in a row                                                                                                                                                                   |
| `breaker`               | object         | `failures`: reasons per item; `failure_streak`: failed attempts since the last merge or resume                                                                                           |

`state` does not say whether the process is alive; the loop holds a lock on `loop.lock` in the same directory for as long as it runs.

### `decisions.jsonl`

Append-only, one JSON object per line. Each cycle adds one line (and one per applied outcome, a `paused` line when the third policy error or the breaker pauses foreman, and a `parked` line for each newly gated item), and `start`, `resume`, `pause` and `stop` add one each. Lines are never rewritten. Skip a line that does not parse: a crash can leave one incomplete.

```json
{
  "time": "2026-01-01T12:00:00Z",
  "cycle": 1,
  "state": "running",
  "action": "idle",
  "item": null,
  "reason": "backlog empty"
}
```

| Field    | Description                          |
| -------- | ------------------------------------ |
| `time`   | RFC 3339, UTC                        |
| `cycle`  | Cycle number at the time of the line |
| `state`  | State after the decision             |
| `action` | See below                            |
| `item`   | [Item id](#item-ids) or `null`       |
| `reason` | Short text                           |

Actions: `start` (also used by `resume`), `tick`, `dispatch`, `idle`, `pause_until`, `outside-window`, `at-cap`, `would-dispatch`, `policy-error`, `parked`, `revived`, `killed`, `paused`, `stopped`, and `merged`, `failed`, `gated` (one per applied policy [outcome](#policy-command), with its `detail` as the reason). This version writes all of them but `tick`; older logs also contain `tick`.
