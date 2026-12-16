---
title: "web"
description: Serve a read-only mobile web panel of the running agents
---

Serves a small installable web app that shows every running agent, waiting ones first, and the recent output of each. It runs until you press Ctrl-C.

```bash
workmux web [--port <port>] [--ts-port <port>] [--no-tailscale]
```

The server only listens on `127.0.0.1`. When Tailscale is available it is also published to your tailnet with `tailscale serve` (never `funnel`), and that one route is removed again on exit.

At startup it prints a pairing link and a QR code. Open either on your phone to pair it. The token is new on every start, so pair again after a restart. Anyone with the link can read your agents' output.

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

| Key                    | Default | Limit                                   |
| ---------------------- | ------- | --------------------------------------- |
| `max_connections`      | `64`    | Connections served at once.             |
| `request_timeout_secs` | `5`     | Time to receive a whole request.        |
| `command_timeout_secs` | `15`    | Time for one `tailscale` command.       |
| `max_header_bytes`     | `16384` | Request line and headers.               |
| `max_body_bytes`       | `4096`  | Request body.                           |
| `output_lines`         | `200`   | Lines of agent output shown.            |
| `max_output_lines`     | `1000`  | Most lines a client may ask for.        |
| `max_blank_lines`      | `2`     | Consecutive blank lines kept in output. |

## Tailscale setup

`tailscale serve` needs HTTPS certificates, which you enable in the [admin console](https://login.tailscale.com/admin/dns) under DNS. Without them the panel prints why and stays on localhost.
