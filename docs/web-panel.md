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

## Bot page

**Open chat** on a chat bot's card opens its page (`#bot=<id>`). Opening it starts nothing: **Start chat**
does. The page is the bot's own conversation, with the composer and the question of its chat above it. A
permission prompt is answered with **Allow once** or **Deny**.

The bar under the header says what the chat is doing. **Pause** stops the bot from starting new work and
**Resume** lets it go on; both are saved with the bot, so the terminal shows the same. Unfolding the bar
shows the bot's agents, **Raw**, **New chat** and its settings, which are changed in the terminal. The
back button counts the other bots that need you.

Under its state the bar counts the bot's agents (`1 waiting · 2 working · 1 done`). Unfolded, it lists
them, each orchestrator with the workers it leads. An agent that ended reads `ended`. The waiting agent
that asked first shows its question under its row; selecting a row opens that agent.

As in the Chat tab, a message is refused while unsent text is left in that chat's input box.

## A chat bot's card

A chat bot's card in the **Bots** tab has the same agents row as a foreman bot's and, while something
waits, its oldest question with `1 of 2` when more follow. The chat's own permission prompt is answered on
the card with **Allow once** or **Deny**. An agent's question has an **Open** button and is answered on the
agent's page. A command known to delete shows `This deletes something.`, as in the terminal. The panel
never offers to allow a command from now on. An answer names the prompt it was shown for, so a prompt that
changed is refused, and the reason stays on the card. The line about deleting shows wherever the panel shows
a prompt, also on an agent's page and in the Chat tab.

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

## Bots tab

The **Bots** tab (`#tab=bots`) replaces the **Foremen** tab. Old `#tab=foremen` links open **Bots**.
The tab badge counts the bots that need you.

- Each bot is a card with a 4px left border in its status color (`--error` for `loop died`,
  `--waiting` for any other bot that needs you, otherwise its state tone). It shows the bot's name,
  kind and state word (`foreman bot · running`, `chat bot · waiting 4m`), note, and one button at top
  right when its state calls for **Start** or **Resume**.
- A foreman bot has a collapsible **Agents row** (`<details>`, at least 44px high) showing counts in
  order (`waiting`, `working`, `done`, `check`, `idle`, `ended`, `can't tell`, `parked`) and agent
  names on one truncated line. Opening it shows the first waiting agent's question with a button to
  open it, its in-flight items with their pull request line and nested agents, parked items, last
  decisions, details (goal, repository, cycle, quota), and **Pause**, **Resume**, **Stop** or **Start**.
- **Stop** asks for confirmation before stopping, noting any orchestrators or workers that keep
  running. **Start** uses the three-step dialog with the codemaxxing warning.
- If an action fails, the card's note shows the reason in `--error` followed by the latest state from
  the server (omitted if the follow-up refresh also fails), and the buttons come back.
- When the connection is lost, the pill reads `offline`, a notice shows how old the last good reply
  is, and every button in the tab is disabled while the existing cards stay on screen.
- On screens 701px and wider, bot cards flow in a grid (`repeat(auto-fill, minmax(22rem, 1fr))`).
- Unreadable records appear as a muted card (`can't read it`) with no buttons and do not count in the
  badge. Orchestrators without a foreman appear as muted rows with **Start**.

## Bots API

`GET /api/bots` returns the terminal dashboard's bot model joined with foreman metadata, nested
item titles and pull requests, unreadable records, orphan repositories, `need_you`, and `timeout_ms`.
It uses the same sign-in gate as every `/api` route (returning `401` with no bot data when unpaired),
sets an `ETag` (returning `304` on matching `If-None-Match`), and returns `200` with empty lists when
no bots exist. Actions keep using `POST /api/foreman/{pause,resume,stop,start}` with `{loop_id}`.
`GET /api/foreman` stays unchanged for already-open pages.

A chat bot also carries `chat` (`is_paused`, `pause_reason`, `settings`), `rows` (its agents) and, while
something waits, `asks`: `who`, `pane_id`, `question`, `detail`, `deletes`, `dialog` (only for the
chat's own prompt), `is_own`, `age` and `total`.
`GET /api/bots/{id}/chat` answers like `GET /api/chat` for that bot's chat,
`POST /api/bots/{id}/chat/start` starts it, and `POST /api/bots/{id}/pause` and `/resume` pause and
resume the bot.

## Graph API

`GET /api/graph` returns the orchestrators and agents (running and ended) with
their spawn order, timestamps, role/model/effort, status, PR, and checks. It
uses the same authentication as every `/api` route, sets an `ETag` that ignores
`generated_at` alone (returning `304` on matching `If-None-Match`), and returns
`200` with `history_error` set when only the run ledger cannot be read.
