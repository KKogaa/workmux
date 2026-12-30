# Screens

What each screen is for and what matters most on it. How they look (colors, components, keys and
states) is in [design-system.md](design-system.md).

Everything here is in the code today.

## Terminal dashboard

For seeing many agents at once. The tabs, in order:

| Screen | What it shows | What matters most |
|---|---|---|
| Agents | A row per agent, workers under their orchestrator, with a live preview of the selected one | Which agent needs you, and answering it without leaving the dashboard |
| Graph | Every orchestrator with the agents it spawned, across projects | Who spawned what, and what each one is doing |
| Bots | Every bot (foreman and chat) as a tree with its work, parked items and last decisions | Which bot needs you, answering a chat bot's question, and pausing, resuming, stopping or starting a bot |
| Worktrees | A row per worktree with its git, PR and agent status, plus details and the git log of the selected one | What is unfinished and what can be removed. A removal says what is lost |
| Usage | Quota left in each pool, or the output of the configured command | Which pools are free, which are blocked and when the next one opens |
| Costs | Total for the chosen period, a table by run, task, project and more, and the detail of the selected row | What was spent, and on what |
| Chat | One ongoing chat with an agent in the home folder | Asking right away, with nothing to choose first |

Agents is always there. Worktrees can be turned off, Usage needs a source and Costs needs a
command. The diff opens over the whole screen from Agents.

## Bots tab (#248)

All bots (foreman and chat) sit in one list, third in the dashboard after Graph, always visible.
The tab label is `Bots N` when `N` bots need you, and `Bots` when none do.

- **One line per bot**: fold mark, shape, name, kind (`foreman` or `chat`), state word, and note.
  When a bot is folded and has agents or parked items, one agents line hangs under it with waiting
  agents first, then working, then the rest, and `· N parked` at the end.
- **Order**: bots that need you first, then running or working, then the rest; alphabetical within
  each group. Everything starts folded.
- **Split by content**: the tree takes the rows it needs while leaving at least 11 rows below for
  the lower part (no resize key on this tab). When the tree does not fit, it scrolls with the
  selection and shows `N more above` / `M more below`.
- **Opened foreman bot**: `Enter` on a foreman bot shrinks the tree to that bot (unfolded) plus a
  summary line for the rest; below sit **Last decisions** (62%) and **About** (38%), or **Last
  decisions** alone under 80 columns. `Esc` returns to all bots.
- **Opened chat bot (#251)**: `Enter` shrinks the list to that bot plus the summary line, and its
  chat takes every row below, never less than 6. `i` in the list opens it and types at once. See
  [In a bot](#in-a-bot-251).
- **Selected chat bot**: the lower part shows the end of its chat with `Enter opens it`. When its
  chat isn't running, it shows `Enter starts its chat` with its job and repos. Selecting a bot never
  starts its chat.
- **Changing bots (#252)**: `c` opens a form for a new bot, `e` the same form for the selected bot,
  and `D` asks before it removes one. See [Create, edit and remove a bot](#create-edit-and-remove-a-bot-252).
- **A chat bot's agents (#256)**: they are listed under it like a foreman's, and above its chat when
  `w` opens them. See [A chat bot's work and questions](#a-chat-bots-work-and-questions-256).
- **Needs your answer card**: when the selected bot's chat or one of its agents asks something, a card
  with an `accent` border appears last above the footer, with the oldest question first. An agent's
  question is answered where it runs; a chat bot's own question is answered on the card.
- **Narrow windows (< 80 columns)**: name and right-aligned state on line one (no kind word), an
  optional note on line two for urgent states, and the agents line below.

| Source | Word | Note |
|---|---|---|
| Running | `running` | last decision, or `worker <name> asks you, <age>` when an agent waits |
| PausedByPolicy | `sleeping` | `<reason> until <HH:MM>` |
| OutsideWindow | `sleeping` | `outside its working hours` |
| Paused by the user | `paused` | `you paused it <age> ago, r resumes it` |
| Paused for another reason | `paused` | `needs you: <reason>, r resumes it` |
| Dead | `loop died` | `needs you: s starts it again` |
| Stopping / Stopped | `stopping` / `stopped` | `finishing its last cycle` / `s starts it` |
| Damaged record | `can't read it` | the reason |
| Chat bot paused by the user | `paused` | `you paused it` |
| Chat running, agent known | Agents' word with age | `asks you: <what it asks to run>`, or `needs you: its chat asks you something` when the question can't be read, else its job |
| Chat bot whose agent waits | its own word | `worker <name> asks you` |
| Chat running, agent unknown | `running` | its job |
| Chat not running / unknown | `not running` / `can't tell` | its job |
| Chat starting from this dashboard | `starting` | its job |
| Chat that could not start | `not started` | `r tries again`, or `Enter tries again` in the list |
| Chat that ended while this dashboard showed it | `chat ended <age>` | `r starts it again`, or `Enter starts it again` in the list |

## Web panel

For answering one agent from a phone. Five tabs; an agent opens from Agents or from Bots. On every tab,
a count on Agents says how many agents need you, and a count on Bots says how many bots need you.

| Screen | What it shows | What matters most |
|---|---|---|
| Agents | Cards in groups: Needs you, Working, Done, Stale | The agents that need you come first, one tap away |
| Graph | Every orchestrator with the agents it spawned, as a map | Who needs you, what each agent is doing, and who spawned what and when |
| Bots | A card per bot (foreman and chat): state, note, one-line agents row, and for foreman bots its items with their PR, last decisions, details and Pause, Resume, Stop or Start | Which bot needs you, and whether each foreman bot is moving |
| Quota | Used, cap and reset time of each harness | Whether quota blocks new work, and until when |
| Agent detail | Status, the question if there is one, the conversation or terminal output, keys and a text field | Reading the question and answering the right agent |
| Chat | The same chat as the dashboard, with the parts of the agent detail | Carrying on the same conversation from anywhere |

A device that is not paired sees only the pairing form.

## Chat

One session, shown by both surfaces. It asks before acting, even when codemaxxing is on, and it is
not a row in Agents.

### In the terminal (#187)

| Moment | What happens |
|---|---|
| Opening the tab | With no chat running, it starts one or resumes the last one: a spinner and `Starting the chat...` inside the frame. Keys go to the chat as soon as it is ready. With a chat already running, it shows the conversation and keys stay with the dashboard until `i` |
| Typing | A framed panel like the Agents preview, titled `INPUT: chat`, in `success` |
| Leaving the chat | `dashboard.input_exit_key`. When that is `Esc`, by default or set explicitly, Chat uses `Ctrl+q`, so `Esc` still reaches the agent |
| Dashboard keys | The title is `Chat`, in `border` and `header`. Footer: `i Input`, `n New chat`, `W Web`, `Tab`, `q Quit`. A narrow window leaves out `W Web` so that `q Quit` fits |
| Failed start | The reason in `danger`, what to do, and `r` to try again |
| Chat ended | When it ends while this dashboard is open, the same as a failed start: why it ended, and `r` to start again. Opening the tab does not restart it |
| New chat | A popup with `y new chat  n cancel`. It says that the reply in progress will stop and that the chat stays in the agent's own history, by name: "Claude's own history" |
| Last chat not resumed | A new chat, with a notice in `warning` at the right of the frame's title line |
| With a multiplexer other than tmux | The tab is left out, like any tab with no source |

What matters most: it behaves like the session itself, and it is always clear who gets the keys.
Input mode today drops Shift+Tab, Page Up, Page Down, Home, End and Delete. Chat needs them:
Shift+Tab changes Claude's permission mode.

### In a bot (#251)

An opened chat bot has the same chat as the Chat tab. Only this differs:

| Moment | What happens |
|---|---|
| Failed start | The advice adds that `e` changes the bot's job or repositories |
| Opening the bot | With its chat not running, it starts or resumes it. Keys go to the chat when it is ready, unless you left the bot first. A failed or ended chat starts again when you open the bot again, not when you come back to the tab |
| Dashboard keys | The title line ends with `i to type`. Footer: `i Type`, `N New chat`, `j/k Scroll`, `Esc All bots`, `q Quit` |
| Its updates can't start | The chat works, with the notice `This bot won't hear about its work` where the Chat tab says that the last chat was not resumed |
| Its triggers | Up to three rows above the chat, the ones that need a person first, then how many more. `t`, or a click on a row, opens the page. A bot without triggers looks as before |
| `t` | The triggers page takes the chat's place: a list with state, event, projects, count and last wake, and the selected trigger's state, instruction and rule below. `t` or `Esc` goes back to the chat. Under 80 columns each trigger takes two lines |
| A trigger's state | `◌ watching`, `‖ held` with why, `‖ paused`, or `✗ can't run` |
| `p`, `r`, `D` on the page | Pause, resume (or start the bot's updates when they are off), and remove after asking. They do what `workmux bot trigger` does. The row says what is running, and changes only once it is saved |
| A change that fails | The reason, and the key that tries again, replace the trigger's state until the next try or until the page closes |
| Its chat asks to trust a folder | The bot needs you, and its note says `asks you to trust the folder ~`. The card has no `y` or `n`: only you answer it, in the chat. Its triggers are held until then |
| Its updates are off | The note says `can't wake` and the bot needs you. Opening the bot starts them |
| New chat | `N`, with the same popup. `n` stays free, because on Bots it only means deny or cancel |
| Another bot needs you | Typing stays with the opened bot, and its chat keeps its place and size. Only the summary line and the count on the tab change |
| The opened bot is removed | Back to all bots, with a message. Keys typed for it go nowhere until you leave input mode |
| With a multiplexer other than tmux | The reason in `danger`, with no key to try again |

### A chat bot's work and questions (#256)

| Moment | What happens |
|---|---|
| Its agents | `w` on an opened chat bot lists them above the chat and moves the keys there, first to the one that waits. The line below says how many run, its limit, its repositories and whether it starts work on its own or asks first. `Enter` goes to an agent, `o` opens its pull request, `w` or `Esc` goes back to the chat |
| Its chat asks permission | The card shows the whole question, and `This deletes something.` in `danger` when the command deletes. `y` allows it once and `n` denies it, both sent to the chat. `a` always allows it, see [Always allow](#always-allow-324-325) |
| The agent's own "don't ask again", or two ways to say no | Never on the card. The chat above still offers them, with `i` |
| One of its agents asks | The same card with `Enter go to it and answer there`, without `y` or `n` |
| The question doesn't fit | `Too long to show here`, without `y`, `a` or `n`. `i` answers it in the chat |
| The question can't be read | No card for a chat's question; the chat shows it. It still counts as needing you |
| Its chat asks to trust a folder | A card without `y` or `n`: `i` answers it in the chat, or `Enter` opens the chat from the list |
| Pause and resume | `p` and `r`, as for a foreman bot. The chat stays open and still takes messages |

A key can approve a deletion, so a key meant for something else must never answer:

- `y`, `a` and `n` work only after the whole card was in view, with nothing over it, for one second. Before
  that they send nothing and the second starts again, so a held key never answers.
- Only a key pressed after the card showed its keys as working counts. One that waited while the
  dashboard was busy does not.
- The second starts again while the dashboard's own tmux window is hidden, or its pane is in copy mode.
- A popup, typing, the list of agents, another tab, another selection or another question takes the
  card away, and the second starts again.
- Before the key is sent, the question is read again. When it changed or closed, nothing is sent.
- `Y`, `A`, `Enter`, a paste, a click and the command palette never answer.

What matters most: you know what you allow before you allow it.

### Always allow (#324, #325)

In the terminal. The web is designed and not built yet (#325): until then its card has only "Allow once"
and "Deny". It works like Grok Bot's button, but saves a narrower rule.

| Moment | In the terminal | On the web |
|---|---|---|
| Its chat asks permission | `y allow once`, `a always allow`, `n deny`. The line above them says `Always allow saves a rule for this exact command in <folder>.` | The same line, and the buttons "Allow once", "Always allow" and "Deny" |
| The rule is saved | `✓ Allowed, and saved as a rule`, the command, and `This bot won't ask again for this exact command in <folder>.` `t` opens the rule. The card stays until the next key or the bot's next question | The same text, `Edit or remove it in the terminal, with workmux bot rule.` and "Close" |
| There were 20 allow rules | Also `The list was full, so your oldest allow rule is gone: <rule>` | The same |
| An ask-first rule caused the question | No `a`. The card says `Your rule asks first for commands that start with: <words>`, and `t` opens the form with that rule. The question stays open | The same line, with "Allow once", "Deny" and "Edit rule". That opens a small form for this rule only: Command, Covers and Where, with "Cancel", "Remove rule" and "Save". The question stays open |
| The command deletes | No `a`. `No rule can allow a command that deletes, so it asks every time.` | The same line, without "Always allow" |
| No rule may cover it for another reason (#308), such as a file edit, a variable, a nested command, writing to a file with a redirect, a change to a bot, its rules or settings, or a program that runs other programs or presses keys for a person (a shell, `sudo`, `tmux`, `workmux send`) | No `a`. `No rule can allow this, so it asks every time.` | The same |
| Another bot's message started the turn | No `a`. `Another bot's message started this, so you can only allow it once.` | The same |
| Not a permission request, the folder-trust question, or an agent's question | No `a`, as today | No "Always allow", as today |
| The question changed, or the rule can't be saved | Nothing is saved or sent, and the card gives the reason | The same |
| The rule is saved, but the answer can't be sent | The card says both | The same |

- The saved rule holds for the same tool, the same exact command and the same folder. The person can edit it
  to cover commands that start with the same words, or more of the bot's projects. workmux never widens it.
- A bot has up to 20 ask-first and 20 allow rules, each up to 1,000 characters. Ask first wins.
- Only a person's press saves a rule. The bot, its agents and other bots can't press it or change a rule.
- The card sends the chat a one-time yes. The rule is saved with the bot, never in the agent's own settings.
- For a tool that isn't a command, the rule holds for the same tool with the same input, and the lines say
  `exactly this` in place of `this exact command`.
- workmux knows the tool, the command and the folder from the agent's hook, not from the screen. Without that
  record, or when the screen shows something else, there is no `a` and no line about a rule.
- The question still stays until it is answered, however long that takes.
- The terminal lists all rules under Rules, one of the parts of the page that `t` opens on a chat bot. Each
  rule says `exactly` or `starts with`, where it holds, and how and when it was added. On the web only the ask-first
  rule that raised the question can be edited.
- Until the Rules part is built (#315), `t` doesn't open a rule. The card says
  `Edit it with: workmux bot rule`, or `Edit or remove it with: workmux bot rule` once a rule is saved.

What matters most: "Always allow" never allows more than the command you just read.

### Create, edit and remove a bot (#252)

| Moment | What happens |
|---|---|
| `c` in the list | The form **New bot**: Kind, Name, Job, Repos, At once and Start. The bot starts from the chat settings' agent, which the form shows but does not change |
| Kind is Foreman bot | The form asks for one repository without a foreman bot and a goal. Its other settings are in the global config, and the form says so |
| The repositories aren't listed yet | The form is open and takes typing, with `Loading the repositories...` in that field. If they can't be read, the reason goes there in `danger` |
| `e` on a chat bot, also when opened | The same form with its values and no Kind. Only what changed is saved. When its chat runs, the form says that the chat uses the old job and repositories until its next start |
| `e` on a foreman bot | No form: a popup names the settings in `config.yaml`, under `foreman`. `o` opens the file in a new window |
| A wrong value | The message goes under its field, that field gets the focus, and everything typed or marked stays |
| `Esc` in the form | Closes it at once, and nothing is created. While a save runs, keys do nothing until it ends |
| `D` on a chat bot | A confirmation that says what is deleted and what is kept. On a foreman bot it says that `X` stops it |
| After a save | The change shows at once. A new bot is selected but not opened, so no chat starts |

### On the web (#189)

| Moment | What happens |
|---|---|
| No chat running | A "Start chat" button. Opening the tab does not start it |
| Starting | The button is disabled and reads `Starting...`, with "You can type as soon as it is ready." in `--muted` below it, until the chat is ready |
| Failed start or chat ended | A "Try again" button, with the reason in `--error` below it |
| Chat running | A normal tab, so the other tabs and their badges stay visible. Status, Tools, Raw and New chat go above the conversation |
| New chat | A dialog titled "New chat" that asks "Start a new chat?" with the same warning as the terminal, and "Cancel" and "Start" buttons |
| Permission prompt | The question card of the agent detail, with numbered buttons once #108 merges |
| Last chat not resumed | A new chat, with a notice (`.reason`) above the conversation |
| Unsent text in the dashboard | The phone's message is refused with the reason and stays in the text field |

What matters most: it is the same conversation, and a message from the phone is never merged with
half-typed text in the dashboard.

### A bot on the web (#258)

The bot's page is the Chat tab's chat under a **Bot bar**, with no tabs. Only this differs:

| Moment | What happens |
|---|---|
| Loading | The bot's name in the bar, `Loading...` below |
| Chat not running | `not running` in the bar, a "Start chat" button and "It goes on with the last conversation, if there is one. Its agents keep running either way." Opening the page does not start it |
| Starting, failed, ended | The bar reads `starting`, `not started` or `chat ended 8m`, with the Chat tab's button and reason below |
| Waiting on you | `waiting 4m · needs your answer`, and the question below the conversation in an orange card. A permission prompt has "Allow once", "Always allow" and "Deny", see [Always allow](#always-allow-324-325) |
| Paused | A "Resume" button and a notice under the bar. The chat still takes messages |
| Its agents | The bar counts them under the state. Unfolded, it lists each with the workers it leads, and the oldest question of an agent under its row |
| Unfolded bar | The agents, then Status, Tools, Raw, New chat and the settings |
| On its card in Bots | The agents row, and the oldest question. The chat's own has "Allow once", "Always allow" and "Deny"; an agent's has a button to open it. `This deletes something.` in `danger` when the command deletes, without "Always allow" (#325, not built yet), see [Always allow](#always-allow-324-325) |
| Removed bot | Title `Bot`, "This bot no longer exists." |

## Graph on the web (#221)

A map of every orchestrator and the agents it spawned, in the web panel. It answers three questions, in
this order: who needs you, what each agent is doing, and who spawned what and when. The terminal Graph
tab draws the same trees as boxes, cards and rows, with read-only details on `Space` (#219), see
[design-system.md](design-system.md#terminal-dashboard).

How you get there: a `Graph` tab after Agents, with the link `#tab=graph`. In the terminal Graph tab, `o`
opens that link and starts the panel if it is off. `W` keeps its meaning.

### Layout

| | Computer | Phone (700px or less) |
|---|---|---|
| A team | Orchestrator at the left, its agents in a column at the right in spawn order, oldest at the top, a curve to each | Orchestrator, then its agents indented under it, joined by one line down the left |
| All teams | One to four columns, whichever count shows them largest | One column, moved up and down |
| Agents with no orchestrator | Last, under `No orchestrator`, with no curves | The same |
| Opening view | Everything fits | Full width, from the top |
| Details | At the right; the view moves to fit the selected team | A sheet from the bottom; the card moves into the space above it |

Order shows in three ways: the place in the column, the spawn number, and the lifeline, which says when
in the orchestrator's life the agent ran. When the orchestrator's own start is not recorded, its life
starts with its first agent; without an orchestrator there is no number and no lifeline. Ended agents are folded into one stack per orchestrator, below
which the running ones follow.

### What each thing does

| Action | Result |
|---|---|
| Drag, wheel, pinch, double click, the zoom control | Moves or zooms, from 25% to 220%, at the pointer. Fit shows everything again, and picks the number of columns again. A live update keeps it |
| Select a card | Opens its details. Selecting the background or `Esc` closes them |
| `4 need you` | Goes to the agent that has waited longest, then to the next one |
| Filter | Matches name, role, project, task, PR number and status. The rest fades and stays in place |
| Ended | Shows or hides everything that ended |
| Keys | `n` next that needs you, `j` `k` or arrows next and previous, `/` filter, `0` fit, `+` `-` zoom, `Esc` close |

A live update never moves the view or closes the details. New cards slide out of their orchestrator.

### Details

From top to bottom: name, status and time, task; the question in a notice with its numbered answers;
`Open agent` or `Open orchestrator`; a prompt field and Send when there is no question; then PR, branch,
role with model and effort, project, who spawned it (a link to that card), order (`14 of 14`), start and
end; and at the end, the lifeline for an agent under an orchestrator with a known start (with siblings as thin
lines, the selected agent thicker in its status color, and the orchestrator's start time and `now` or end time).
An orchestrator ends with its list of agents in spawn order instead. An agent that ended has no actions.

### States

| State | What happens |
|---|---|
| Loading | `Loading the graph...` in the middle |
| No agents | `No agents yet`, and under it `Agents appear here when an orchestrator starts them.` with a "New orchestrator" button |
| Filter with no match | Everything fades, and `No match` shows under the toolbar |
| Run history cannot be read | A notice (`.reason`) under the toolbar: `Cannot read the run history. Showing running agents only.` and the reason. Running agents are drawn; those whose spawner is not known go under `Spawner unknown`, with no number or lifeline |
| Connection lost | The red pill and an offline notice under the toolbar. The last graph stays, still can be moved and selected, times and beads stop, and actions are disabled |
| Agent is stale | The dashed circle and `stale 5m` in `--muted`, and no beads |
| An action failed | The reason in `--error` under the control in the details |
| Agent ended while selected | The details stay open and change to ended |

Past statuses are not recorded, so nothing on screen may suggest them: a lifeline has one color, that
of the current or last status. Ended agents stay while their orchestrator runs, else 24 hours after
they ended. Only runs with no orchestrator, their own or an ancestor's, go under `No orchestrator`.
An agent started by another agent is in that agent's team, and its details name it under `Spawned by`.

Each card is a button named with its name and status. Tab goes through them in spawn order, team by
team. Opening the details moves the focus into them, and closing them returns it to the card.

## Out of scope

- Bots on the Graph tab.
- A replay of spawns and ends in the web Graph.
- Several named chats, except one per chat bot, or a list of past chats inside workmux.
- Starting the chat before anyone opens it.
- Chat in terminal multiplexers other than tmux, or in the sidebar.
- New looks for the screens that already exist.
