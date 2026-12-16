---
title: "web"
description: Serve a mobile web panel to watch and answer the running agents
---

Serves a small installable web app that shows every running agent, waiting ones first, and the recent output of each. From an agent's view you can also send it a prompt or press a key. It runs until you press Ctrl-C.

```bash
workmux web [--port <port>] [--ts-port <port>] [--no-tailscale]
```

The server only listens on `127.0.0.1`. When Tailscale is available it is also published to your tailnet with `tailscale serve` (never `funnel`), and that one route is removed again on exit.

At startup it prints a pairing link and a QR code. Open either on your phone to pair it. The token is new on every start, so pair again after a restart. Anyone with the link can read your agents' output and type into them.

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

## Options

| Option             | Description                                     |
| ------------------ | ----------------------------------------------- |
| `--port <port>`    | Port on `127.0.0.1`. Defaults to any free port. |
| `--ts-port <port>` | Tailscale HTTPS port. Defaults to `8443`.       |
| `--no-tailscale`   | Serve on localhost only.                        |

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
