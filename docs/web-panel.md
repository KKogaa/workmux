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
