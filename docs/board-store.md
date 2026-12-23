# Local board store

`workmux board` keeps the state of a repository's stories in local files, so that several loops and
workers can share it. It never calls GitHub: the caller imports what it read there and sends the
queued writes itself.

Files live in `$XDG_STATE_HOME/workmux/board/<owner>/<repo>/` (lowercase):

| File | Content |
|---|---|
| `board.json` | Current state and the queue of GitHub writes (`outbox`) |
| `log.jsonl` | One line per saved change: the full new state of each changed item, and the queue when it changed |
| `board.lock` | Exclusive lock held while a command reads or writes the store |

## Commands

| Command | Result |
|---|---|
| `workmux board schema` | `{"v":1}` |
| `workmux board show --repo o/r` | The board; an empty one with `rev` 0 when there is no store |
| `workmux board apply --repo o/r` | Reads `{"v":1,"ops":[...]}` on stdin, saves it in one write and prints `{"v":1,"rev":n,"results":[...]}` |
| `workmux board rebuild --repo o/r` | Moves `board.json` aside, restores items and queue from the log and prints the board |

Each result has a `status`: `ok`, `not_found`, or `conflict` with the `current` item or lease. The
other ops in the request are still saved, and the exit code is 0. A malformed request exits non-zero
and saves nothing.

## Ops

| `op` | Fields | Effect |
|---|---|---|
| `transition` | `item`, `from` (list), `to`, `by`, optional `claim` {`by`, `branch`, `run_id`}, `pr`, `queue` [{`op`, `value`}] | Changes the state only if the current one is in `from`, and queues the GitHub writes with it. `claimed` needs a `claim`; `todo` drops the claim and the PR, and accepts neither |
| `import` | `items`, optional `project`, `etags` | Takes the GitHub fields of each item and keeps its local state; new items start as `todo`. Resets `sync.failures` |
| `note` | `item`, optional `attempts`, `parked`, `conflict` | Sets the named fields; `null` clears `parked` and `conflict` |
| `ack` | `id` | Removes a sent write; for `status`, also sets the item's `gh_status` |
| `retry` | optional `id`, `delay_secs` | Delays a queued write, or the next import when there is no `id` |
| `lease` | `holder`, `ttl_secs` | Takes or renews the sync lease; 0 releases it |

- States: `todo`, `claimed`, `in_progress`, `in_review`, `merged`, `parked`, `closed`.
- `by` in a transition: `foreman`, `worker`, `merge`, `import`, `human`.
- Queued writes: `status`, `assign`, `unassign`.
- Imported item: `item`, `title`, `url`, `open`, `labels`, `depends_on`, `priority`, `size`, `boundaries`,
  `gh_status`, `gh_updated_at`. All are required; `priority`, `size`, `gh_status` and `gh_updated_at`
  can be `null`.

## Recovery

The log is written before `board.json`, so a change that reached only the log is applied by the next
command. A missing or unreadable `board.json` is restored from the log by any command; the unreadable
file is kept as `board.json.aside-<time>`. A restored board has no `sync.imported_at`, which tells the
caller to import again. A board written by a newer version is refused and left as it is.
