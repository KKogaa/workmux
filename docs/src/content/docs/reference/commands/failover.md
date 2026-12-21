---
title: "failover"
description: Move a worker to another harness when it hits its usage limit
---

When a pane ends its turn on a usage limit (the `limits.patterns` that put it in `check`), workmux can carry its work to another harness by itself. A transient rate limit (`wait` exit 7) is not a usage limit and is never failed over.

```yaml
failover:
  enabled: true            # default: on for codemaxxing panes, off for the rest
  route_command: fleet-route failover
  route_timeout: 60s
  max_failovers: 2         # per item; then one ntfy push and a human takes over
  transcript_messages: 12  # last messages of the old session put in the handoff prompt
  transcript_chars: 4000
  pane_tail_lines: 40      # last report taken from the pane when there is no transcript
  reason_chars: 500        # usage-limit message passed to the route command
  route_poll_ms: 200       # how often the route command is checked for completion
```

The status hook starts `workmux failover run --pane <id> --reason <text>` in the background. Nothing polls.

## Route command

`route_command` runs with `sh -c`, like the foreman's [policy command](/reference/commands/foreman/#policy-command): JSON on stdin, JSON on stdout. workmux has no model list of its own.

stdin:

```json
{
  "v": 1,
  "event": "failover",
  "kind": "worker",
  "item": "feat-x",
  "exhausted": {"harness": "claude", "model": "opus"},
  "skip": ["claude"],
  "reason": "Usage limit reached for 5 hour",
  "attempt": 1
}
```

`kind` is `worker` or `orchestrator`. `skip` has every harness the item already ran out on, plus the current one.

stdout:

```json
{"candidate": {"harness": "codex", "model": "gpt-5", "effort": "high"}, "resets": []}
```

With every harness out of quota, answer `"candidate": null` and list when each one resets:

```json
{"candidate": null, "resets": [{"harness": "claude", "until": "2026-12-21T07:30:00Z"}]}
```

## What happens

- **Candidate returned (worker).** A new worktree and branch `<branch>-failover-<n>` is created from the old branch, the old worktree's uncommitted and untracked changes are copied into it, and the new agent starts with a handoff prompt: the original task, the branch, what the old worker reported last, a bounded tail of the session transcript (Claude Code keeps one) with its path, and that it is a continuation. The old worktree and window are left alone.
- **Candidate returned (foreman orchestrator).** The foreman's in-flight entry moves to the new orchestrator (same item, new pane, harness and model), its workers are relinked, and the decision log gets a `failover` line. Orchestrators that no foreman owns are not failed over.
- **No candidate.** Nothing is spawned and the pane stays in `check`. A foreman-owned orchestrator pauses the foreman until the earliest reset the route command gave.
- **Too many failovers.** After `max_failovers` hops for one item, workmux stops, marks it `needs_human` and sends one ntfy push (`notifications.ntfy`).

The old pane shows as `handed-off` in `workmux status` and `workmux list --json` (`status: "handed-off"`, `handed_off_to: <new handle>`), so `fleet-worker wait` does not run a second handoff.

## State

`<state dir>/failover/ledger.json` links each old pane to the one that replaced it, and records the escalations. Entries are keyed by the multiplexer server's start id, so a pane id or worktree path reused after a server restart is not mistaken for a handed-off one, and a new worker on a reused branch starts its own count. If the ledger cannot be read, `status` and `list` print a warning.

The background run appends what it did, or why it failed, to `<state dir>/failover/failover.log`. If an attempt fails after it created the new branch, the next attempt picks `<branch>-2`, `-3` and so on.
