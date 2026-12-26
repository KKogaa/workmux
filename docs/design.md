# Screens

What each screen is for and what matters most on it. How they look (colors, components, keys and
states) is in [design-system.md](design-system.md).

Everything here is in the code today.

## Terminal dashboard

For seeing many agents at once. The tabs, in order:

| Screen | What it shows | What matters most |
|---|---|---|
| Agents | A row per agent, workers under their orchestrator, with a live preview of the selected one. Foreman lines go above the table | Which agent needs you, and answering it without leaving the dashboard |
| Graph | Every orchestrator with the agents it spawned, across projects | Who spawned what, and what each one is doing |
| Worktrees | A row per worktree with its git, PR and agent status, plus details and the git log of the selected one | What is unfinished and what can be removed. A removal says what is lost |
| Usage | Quota left in each pool, or the output of the configured command | Which pools are free, which are blocked and when the next one opens |
| Costs | Total for the chosen period, a table by run, task, project and more, and the detail of the selected row | What was spent, and on what |
| Chat | One ongoing chat with an agent in the home folder | Asking right away, with nothing to choose first |

Agents is always there. Worktrees can be turned off, Usage needs a source and Costs needs a
command. The diff opens over the whole screen from Agents.

## Web panel

For answering one agent from a phone. Four tabs; an agent opens from Agents or from Foremen.

| Screen | What it shows | What matters most |
|---|---|---|
| Agents | Cards in groups: Needs you, Working, Done, Stale | The agents that need you come first, one tap away |
| Foremen | A card per repository: state, why it waits, its items with their PR, and Pause, Resume, Stop or Start | Whether each foreman is moving, and if not, why |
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

## Out of scope

- Several named chats, or a list of past chats inside workmux.
- Starting the chat before anyone opens it.
- Chat in terminal multiplexers other than tmux, or in the sidebar.
- New looks for the screens that already exist.
