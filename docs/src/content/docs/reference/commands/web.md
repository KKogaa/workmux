---
title: "web"
description: Serve a mobile web panel to watch and answer the running agents
---

Serves a small installable web app that shows every running agent, waiting ones first, and the recent output of each. From an agent's view you can also send it a prompt or press a key. It also shows [foreman](#foreman), with pause, resume and stop. It runs until you press Ctrl-C, or in the background with `--detach`.

```bash
workmux web [--port <port>] [--ts-port <port>] [--no-tailscale] [--detach | --toggle]
workmux web status [--json] [--qr]
workmux web stop
```

The server only listens on `127.0.0.1`. When Tailscale is available it is also published to your tailnet with `tailscale serve` (never `funnel`), and that one route is removed again when the server stops.

At startup it prints a pairing link and a QR code. Open either on your phone to pair it. The token is new on every start, so pair again after a restart. Anyone with the link can read your agents' output, type into them and stop foreman.

## Running in the background

`workmux web --detach` starts the server, prints the QR code and returns. The server keeps running after you close the terminal, until you run `workmux web stop`. While it runs, `workmux web` prints the same link again instead of starting a second server.

`workmux web status` shows the URL, mode, process id and uptime. The access token is left out unless you pass `--qr`. `workmux web --toggle` starts the background server if it is stopped and stops it if it runs.

The running server is recorded in `$XDG_STATE_HOME/workmux/web.json`, readable only by you because it holds the token. If the server dies without cleaning up, the next `workmux web` or `web stop` removes the record and the Tailscale route it left. When the route cannot be removed, you get the command that removes it.

The background server reads your global config only, so `web:` settings in a project's `.workmux.yaml` do not apply to it, other than the ports.

## From the dashboard

Press `W` on any tab of [`workmux dashboard`](/reference/commands/dashboard/), or pick **Toggle web panel** in the command palette. This starts the server if needed and shows the URL and QR code. In the popup, `s` stops the server, `c` copies the pairing link and `Esc` closes the popup and leaves the server running. The footer shows `W Web (on)` while it runs.

## From tmux

Add this to `~/.tmux.conf` to open the panel with prefix + `W`:

```bash
bind-key W display-popup -E -w 64 -h 34 "workmux web --toggle"
```

## Controlling an agent

The box at the bottom sends a prompt the way `workmux send` does. It is refused while the agent has a dialog open.

The buttons above it press one key:

| Button   | Keys                                                                                           |
| -------- | ---------------------------------------------------------------------------------------------- |
| `Yes`    | The one-time "yes" option of an open permission dialog, else `y` and Enter.                    |
| `No`     | Escape if a dialog is open (or the agent is `waiting` without saying why), else `n` and Enter. |
| `Enter`  | Enter.                                                                                         |
| `Esc`    | Escape.                                                                                        |
| `Ctrl-C` | Ctrl-C.                                                                                        |

`Yes` and `No` answer only the dialog the page showed you. If it has changed since, nothing is sent.

Dialogs are read only for local Claude Code and Antigravity agents. For other agents, check the output before you press `Yes`. A remote agent with no local pane takes prompts but no keys.

## Starting an orchestrator

**New orchestrator** at the top of the agent list starts an [orchestrator](/reference/commands/orchestrator/) from the phone. Pick where, then the harness, model and effort from `orchestrator.harnesses`. The configured defaults are preselected and the last choice is remembered on that device. The effort step is skipped for a harness without `effort_flag`.

Where is a tmux session and repository workmux already knows, most recent first: those of your agents, running orchestrators and foremen. The server runs outside tmux, so the session is always explicit. If an orchestrator already runs in the place, the picker offers to open it or to start another.

Turning on **Codemaxxing** adds a confirm step before anything starts. It says the orchestrator runs with the harness's skip-permissions flag and every agent it adds inherits it. Starting opens a new window in that session and directory, as `workmux orchestrator --new` does, and then shows its agent view. If the session or directory is gone or the start fails, the page shows the error and no window is left behind.

| Route                     | Description                                                                                                                                                            |
| ------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `GET /api/start-options`  | `{"places": [{"id", "session", "dir", "label", "orchestrators"}], "harnesses": [{"name", "models", "efforts", "default_model"}], "default_harness", "default_effort"}` |
| `POST /api/orchestrators` | `{"place", "harness", "model", "effort"?, "codemaxxing", "new"}`; returns `{"pane_id", "window_name", "started"}`                                                      |

The request can only name a place, harness, model and effort from `GET /api/start-options`; anything else gets 400 and runs nothing. With `new` false and an orchestrator already running there, nothing starts and that one is returned with `started` false; combined with `codemaxxing` that is a 400. A failed start gets 409 with the reason. Both routes need the access token, and the `POST` the same origin, like every other route.

## Foreman

Above the agent list, a card shows each [foreman](/reference/commands/foreman/): its repository, state, cycle, window, in-flight and parked items, and the last 20 decisions. `Pause`, `Resume` and `Stop` do what `workmux foreman pause`, `resume` and `stop` do, except that `Stop` does not wait for the loop to end: the card shows `stopping` until it has. A foreman the policy put to sleep shows `sleeping` and offers `Resume`.

The card uses these routes, which need the access token like every `/api/` route:

| Route                      | Description                                                              |
| -------------------------- | ------------------------------------------------------------------------ |
| `GET /api/foreman`         | `{"foremen": [...]}`; 404 with no foreman, 500 if a record is unreadable |
| `POST /api/foreman/pause`  | Set the pause flag                                                       |
| `POST /api/foreman/resume` | Clear it                                                                 |
| `POST /api/foreman/stop`   | Ask the loop to end                                                      |

With foremen for several repositories, name one in the body of a `POST`: `{"loop_id": "..."}`.

**Start foreman** at the top of the agent list starts a foreman without a terminal. Pick a repository from the same known places as **New orchestrator**. If the repository has no foreman record yet, type an objective: an empty one is refused in the form and nothing is sent. If it has one, the recorded objective is shown and used. A confirm step says that foreman dispatches orchestrators in codemaxxing mode inside its run window. Confirming does what `workmux foreman start --repo <repository>` does, with the foreman window opened in the place's tmux session, and the card appears in the list.

| Route                      | Description                                                                                                  |
| -------------------------- | ------------------------------------------------------------------------------------------------------------ |
| `POST /api/foreman/start`  | `{"place", "objective"?}`; returns `{"ok": true, "message"}`. `objective` is ignored when a record exists |

A place that is unknown, or an empty `objective` for a repository without a record, gets 400. Start refusals get 409 with the CLI's message and nothing starts: a foreman already running, an exposed `codemaxxing audit` item not listed in `codemaxxing.accept`, a state directory that is not writable, or an invalid `foreman.window`. The route needs the access token and the same origin, like the other `POST` routes.

## Options

| Option             | Description                                     |
| ------------------ | ----------------------------------------------- |
| `--port <port>`    | Port on `127.0.0.1`. Defaults to any free port. |
| `--ts-port <port>` | Tailscale HTTPS port. Defaults to `8443`.       |
| `--no-tailscale`   | Serve on localhost only.                        |
| `--detach`         | Run in the background and return.               |
| `--toggle`         | Start in the background, or stop if running.    |

Both ports can be set in the config file:

```yaml
web:
  port: 7777
  tailscale_port: 8443
```

The server's limits can be changed in the same section:

| Key                      | Default | Limit                                       |
| ------------------------ | ------- | ------------------------------------------- |
| `max_connections`        | `64`    | Connections served at once.                 |
| `request_timeout_secs`   | `5`     | Time to receive a whole request.            |
| `command_timeout_secs`   | `15`    | Time for one `tailscale` command.           |
| `ready_timeout_secs`     | `5`     | Time for the background server to start.    |
| `lock_wait_ms`           | `1000`  | Time the server waits for its lock.         |
| `poll_interval_ms`       | `50`    | Pause between checks while waiting.         |
| `max_header_bytes`       | `16384` | Request line and headers.                   |
| `max_body_bytes`         | `4096`  | Request body, other than agent input.       |
| `max_prompt_bytes`       | `65536` | Request body of a prompt or a key.          |
| `refresh_after_input_ms` | `300`   | Wait before re-reading output after a send. |
| `input_timeout_secs`     | `30`    | Time the page waits for a send or key.      |
| `output_lines`           | `200`   | Lines of agent output shown.                |
| `max_output_lines`       | `1000`  | Most lines a client may ask for.            |
| `max_blank_lines`        | `2`     | Consecutive blank lines kept in output.     |

## Tailscale setup

`tailscale serve` needs HTTPS certificates, which you enable in the [admin console](https://login.tailscale.com/admin/dns) under DNS. Without them the panel prints why and stays on localhost.
