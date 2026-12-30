# Event Bus Consumers and Intentional Remaining Timers

When the sidebar daemon event broker (`workmux-events-<16hex>.sock`) is running and healthy, `dashboard`, `foreman`, chat bot updates, `wait`, `send --wait`, and `workmux web` react to broker events instead of running hot polling loops.

## Where the sockets live

The broker socket, the sidebar socket and the sidebar session state live in `/tmp/workmux-<uid>-<16hex>/`, where `<16hex>` is a hash of workmux's state directory (`$XDG_STATE_HOME/workmux`, by default `~/.local/state/workmux`). `TMPDIR` has no effect, so a publisher started with its own `TMPDIR` still reaches the broker. The directory is `0700`, the sockets are `0600`, and the path stays well under the Unix socket limit however long the state directory is. The `<16hex>` in a socket name is a hash of the multiplexer instance, so one tmux server never uses another's broker. `workmux daemon status` prints the broker socket path.

Each consumer keeps an automatic fallback when the broker is unavailable, disconnects, or returns `ResyncRequired`.

## Event-driven consumers

| Consumer | Files | Subscribed topics | When broker is healthy | Fallback when broker is down |
| --- | --- | --- | --- | --- |
| `dashboard` | `src/command/dashboard/mod.rs`, `src/command/dashboard/events.rs` | `agent-status`, `pane-lifecycle`, `git-pr`, `foreman` | Targeted refresh via `AppEvent` `mpsc` channel | `refresh_interval` (`2s`) |
| `foreman` | `src/command/foreman.rs` | `agent-status`, `pane-lifecycle`, `foreman`, `git-pr` | `EventWaiter` blocks on `recv_timeout` up to `next_due` | Sleeps `cycle.poll` |
| Chat bot updates | `src/command/bot_loop.rs` | `agent-status`, `pane-lifecycle`, `foreman`, `git-pr`, `costs-runs` | `EventWaiter` blocks on `recv_timeout` up to `30s`, or `5s` while news waits | Sleeps `5s` |
| `wait` | `src/command/wait.rs` | `agent-status`, `pane-lifecycle` | `wait_for_wakeup` blocks on `recv_timeout` | Sleeps `POLL_INTERVAL` (`2s`) |
| `send --wait` | `src/command/send.rs` | `agent-status`, `pane-lifecycle` | Reuses `wait::wait_for_wakeup` | Sleeps up to `POLL_INTERVAL` (`250ms`) |
| `web` | `src/web/server.rs`, `src/web/assets/app.js` | `agent-status`, `pane-lifecycle`, `foreman`, `git-pr` | `GET /api/events` SSE stream drives coalesced targeted fetches in `app.js` | `setTimeout(poll, ...)` (`LIST_MS` `2s`, `DETAIL_MS` `1.5s`, `HIDDEN_MS` `10s`) with SSE reconnect backoff (`1s` -> `30s`) |

## Run events (`costs-runs`)

| Kind | Published when | Payload |
| --- | --- | --- |
| `status` | The agent of an open run changes status | `run_id`, `workdir`, `from`, `to` |
| `ended` | A run in `runs.jsonl` goes from open to ended, whichever command or cleanup ended it | `run_id`, `project`, `ended_at` (Unix seconds) |
| `clock` | The local time of a bot's time trigger comes (`src/bot_clock.rs`, in the daemon) | `bot_id`, `trigger_id`, `due` (Unix seconds) |

`clock` uses this topic instead of its own because an older broker refuses a subscription that names a topic it doesn't know, which would cost a newer bot loop all its events.

`ended` is published once per run, after the ledger is saved and its lock is released. It is best effort: an event can be missed, so a consumer uses it as a signal to read `runs.jsonl`, which is the record.

## Intentional remaining timers

These timers stay by design even when the broker is healthy:

| Timer | Location | Interval | Reason |
| --- | --- | --- | --- |
| Time triggers | `src/bot_clock.rs` | Until the next due time, at most `5m`; no timer without one | A set time has no event source. The sleep is capped because it doesn't count a suspend or a clock change. Changes to the bot records wake it through a file watcher. |
| Dashboard preview capture | `src/command/dashboard/mod.rs` | `500ms` normal / `100ms` input mode | tmux pane terminal capture has no push event source. |
| Dashboard spinner tick | `src/command/dashboard/mod.rs` | `250ms` | UI animation frame advance only (no I/O). |
| Dashboard safety-net reconcile | `src/command/dashboard/events.rs` | `30s` | Slow reconciliation in case an event or external change was missed. |
| Dashboard GitHub status fetch | `src/command/dashboard/app/background.rs` | `120s`, or `30s` while checks are pending | One batched request for all repositories. GitHub has no push event source, and `git-pr` events don't shorten the interval. A rate limit pauses requests for `1m`, doubling up to `15m`. |
| Daemon GitHub fetch | `src/command/sidebar/daemon/workers.rs` (`GITHUB_FETCH_INTERVAL`, `GITHUB_IDLE_FETCH_INTERVAL`) | `30s` while agents run, at once when an agent's branch comes or goes. `60s` without agents, and then only for a bot with a `pr-merged`, `ci-failed`, `pr-opened`, `pr-reviewed` or `issue-assigned` trigger | One batched request for all repositories, including the pull requests, CI failures, reviews and issue assignments that triggers watch. GitHub has no push event source. New facts are published as `pr-merged`, `ci-failed`, `pr-opened`, `pr-reviewed` and `issue-assigned` events on `git-pr`. The rate limit pause is the same as for the dashboard. |
| Dashboard reconnect sleep slice | `src/command/dashboard/events.rs` | `50ms` (only while disconnected) | Keeps shutdown responsive during reconnect backoff. |
| Dashboard usage probe wait | `src/command/dashboard/app/usage.rs` | `10ms` | Bounded subprocess exit wait inside a one-shot CLI usage probe. |
| Foreman handover check | `src/command/foreman.rs` (`wait_for_loop`) | Bounded (`timeout / HANDOVER_POLLS`) | One-shot stop/handover check, not a serve loop. |
| Chat bot safety net | `src/command/bot_loop.rs` (`QUIET_WAIT`) | `30s` | Slow reconciliation in case an event was missed. |
| Chat bot run check | `src/command/bot_loop.rs` (`RECONCILE_SECS`) | `5m` (only for a bot with a `run-ended` trigger) | A worktree removed by hand publishes no event, so its run is marked ended here. |
| Chat bot exit check | `src/bot_agents.rs` (`CONFIRM_SECS`) | `15s` (only for a bot with an `agent-stopped` trigger) | tmux reports a pane's exit after it happened, and a stopping computer ends agents before its server, so an exit counts after this long. |
| Chat bot waiting news | `src/command/bot_loop.rs` (`NEWS_WAIT`) | `5s` (only while news waits) | Clearing unsent text in a chat publishes no event. |
| `send` same-second wait | `src/command/send.rs` (`sleep_to_next_second`) | Until the next second, at most 3 times | Statuses are timed in whole seconds, so `send` types only once the agent's last change is in an earlier second. `send --if-idle` checks the agent after this wait, right before typing. |
| Remote `wait` polling | `src/command/wait.rs` | `2s` | Remote SSH nodes do not expose a local event broker socket. |
| Web detail pane output | `src/web/assets/app.js` (`DETAIL_MS`) | `1.5s` | Terminal output capture has no push event source; status/lifecycle events still trigger immediate detail refreshes. |
| Web safety-net reconcile | `src/web/assets/app.js` (`RECONCILE_MS`) | `30s` | Slow reconciliation while SSE is connected (also used while the tab is hidden). |
| Web post-input refresh | `src/web/assets/app.js` (`refreshSoon`) | `refresh_after_ms` (`300ms` default) | One-shot refresh after sending prompt text or a keystroke. |
| Web SSE heartbeat | `src/web/server.rs` (`sse_heartbeat`) | `15s` default | Periodic `: keepalive` SSE comment to keep connections alive and detect dead clients via write timeout. |
| Webhook triggers | `src/web/hooks.rs` | None (event-driven) | Signed `POST /hooks/<trigger-id>` requests on the existing web panel server save durably and publish `webhook` on `costs-runs`; no new listener, polling script or timer. |
