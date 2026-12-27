# Web panel

## Which conversation an agent shows

Opening a Claude Code agent in `workmux web` shows the transcript of that pane's
own session, matched by the session id workmux records from the agent's status
hooks. Other sessions in the same folder never appear, even if they wrote last.

The panel shows the pane's screen output instead when no session id is recorded
yet (for example, an agent that has not reported a status), when that session has
no transcript yet, and for remote or non-Claude agents.

## Answering a dialog

A dialog's numbered choices show as buttons, each pressing only its own key. `Yes`, `No` and the
numbered choices answer only the dialog the page showed (the request carries its `dialog` id). If it
has changed since, the server replies 409 and nothing is sent.

## Chat tab

The **Chat** tab shows the same session as `workmux chat` and the dashboard's Chat
tab. Opening it starts nothing: **Start chat** does, and **New chat** replaces the
running one after a confirmation. The tab is there with tmux only.

A message sent from the panel never joins text left unsent in the chat's input
box. It is refused and stays in the panel's text field until that box is empty.
The panel reads the box from the screen, so a harness whose input box it cannot
read refuses messages from the phone.

## Graph tab

The **Graph** tab (`#tab=graph`) draws every orchestrator with the agents it spawned, in spawn order,
with a curve to each. Drag to move; use the wheel, a pinch or the buttons at the bottom right to zoom;
the last button fits everything again. A live update never moves the view.

- **Filter** fades every card that does not match a name, role, project, task, PR number or status.
- **Ended** shows or hides what has ended. The ended agents of one orchestrator are one stack; select it
  to open it.
- **N need you** goes to the agent that has waited longest, then to the next one.
- Keys: `n` next that needs you, `j` `k` or arrows next and previous, `/` filter, `0` fit, `+` `-` zoom,
  `Esc` clear the selection.
- Selecting a card opens its details at the right (a bottom sheet on a phone), with the agent's status,
  task, pending question and numbered answers, `Open agent` / `Open orchestrator`, prompt composer, facts,
  and lifeline (or agent list for an orchestrator). Answers send the shown dialog id so a stale dialog
  returns `409` without sending anything. Failed actions show their reason under the control.

The bar along the bottom of a card is the part of its orchestrator's life when the agent ran. workmux does
not record when an orchestrator you started yourself began, so its life starts with its first agent.

## Graph API

`GET /api/graph` returns the orchestrators and agents (running and ended) with
their spawn order, timestamps, role/model/effort, status, PR, and checks. It
uses the same authentication as every `/api` route, sets an `ETag` that ignores
`generated_at` alone (returning `304` on matching `If-None-Match`), and returns
`200` with `history_error` set when only the run ledger cannot be read.
