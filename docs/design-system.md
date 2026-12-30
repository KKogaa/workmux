# Design system

How the terminal dashboard and the web panel look today, taken from the code. Use what is here
before adding anything. A new color, component or layout needs a line in this file.

Two surfaces, one product:

| | Terminal dashboard | Web panel |
|---|---|---|
| Code | `src/command/dashboard/ui/` | `src/web/assets/` |
| Colors | `ui/theme.rs`, 12 schemes, dark and light | `app.css` variables, dark only |
| Background | The user's terminal | `--bg` |
| Input | Keys, listed in the footer | Touch, targets of 44px or more |
| Goal | See many agents at once | Answer one agent from a phone |

They share words (Agents, Bots, Codemaxxing, status names) and order, not colors: each keeps
its own palette.

## Terminal dashboard

### Colors

Always use a `ThemePalette` token, never a literal color: every scheme and `theme.custom` override
the same tokens. `T` cycles the schemes.

| Token | Use | Default dark | Default light |
|---|---|---|---|
| `text` | Body text, footer labels | 205,214,244 | 76,79,105 |
| `dimmed` | Secondary text, footer keys, inactive tabs, empty states | 108,112,134 | 140,143,161 |
| `header` | Active tab, panel and popup titles, table headers | 180,200,220 | 60,75,95 |
| `border` | Panel borders, tab rule, ` │ ` separators | 58,74,94 | 160,160,175 |
| `help_border` | Popup borders | 81,104,130 | 130,130,160 |
| `help_muted` | Muted text in help | 112,126,144 | 140,143,161 |
| `keycap` | Row jump numbers; the keys of a mode that captures typing | 249,226,175 | 223,142,29 |
| `info` | Working | 120,225,213 | 23,146,153 |
| `success` | Done, on, input mode | 166,218,149 | 64,160,43 |
| `warning` | Needs a check, Codemaxxing on | 249,226,175 | 223,142,29 |
| `danger` | Errors, blocked, what an action destroys | 237,135,150 | 210,15,57 |
| `accent` | Waiting for the user, picker cursor | 203,166,247 | 136,57,239 |
| `current_row_bg` | Row of the current worktree | 24,34,46 | 215,230,215 |
| `highlight_row_bg` | Selected row | 40,48,62 | 200,200,210 |
| `current_worktree_fg` | Name of the current worktree | 244,248,255 | 76,79,105 |

Bold marks what is active or what to press. The `DIM` modifier covers everything behind a popup.

### Layout

- **Tab header**, 2 rows: two spaces, labels separated by ` │ `, then a full-width `─` rule. The
  active tab is `header` bold, the others `dimmed`. Tabs run Agents, Graph, Bots,
  Worktrees, Usage, Costs, Chat. A tab that is off or has no source is left out.
- **Content**: the rest. Agents, Worktrees and Costs split it into a table and a preview, stacked or
  side by side. Usage uses all of it. Graph is trees: an orchestrator's box
  with its agents at the right, in spawn order, each tree 78 columns wide. There is one column of
  trees, or two from 160 columns; under 80 the box is one line above its agents. A header line says
  who needs you and how many run, with the shape legend at the right when it fits. A six-row details
  panel is under the trees, and is left out when fewer than 14 rows remain. When trees do not fit, the
  first or last line counts the agents out of view.
- **Footer**, 1 row.
- Below 80 columns a table row takes two lines and columns are hidden. The header says how many.

### Components

| Component | Look |
|---|---|
| Panel (preview, diff, cost detail) | Square border in `border`, title ` Name ` in `header` on the top line; an optional second title right-aligned on the same line |
| Panel in input mode | Border and bold title ` INPUT: <name> ` in `success` |
| Popup | Centered, rounded border in `help_border`, optional title in `header` bold, screen dimmed behind |
| Confirmation | A popup with the question, a blank line, consequences (`danger` for a loss, `dimmed` for the rest), a blank line and the action row |
| Action row | ` y remove  n cancel`: key bold `text`, label `dimmed` (`render_modal_footer_row`) |
| Picker | A popup with a `> ` cursor row in `accent` bold and an action row |
| Form popup | 76 columns, or the whole width under 80. Labels in a column at the left, or above their field under 80 columns; the focused label is `accent` bold. `>` marks the choice, `[x]` a marked repository, `_` the cursor. An error is in `danger` under its field and the text stays. The body scrolls to the focused field; the action row, with any other error above it, always shows |
| Footer | `key` in `dimmed` + label in `text` bold, separated by ` │ `; `? Help` fixed at the right |
| Toggle in the footer | Label + `(on)` or `(off)`; the `on` is `success` for Web and `warning` for codemaxxing. The codemaxxing label names the switch `C` changes on the selected row: `Project codemaxxing` or `Orchestrator codemaxxing` |
| Codemaxxing mark | `⚡` after a project name: the project switch is on. After an orchestrator name: `⚡ on` in `warning`, or `⚡ off` in `dimmed` when only its project is on; nothing when both are off. The mark is never cut by a long name |
| Input mode footer | `INPUT MODE` in `success` bold, what typing does, exit key in `keycap` |
| Spinner | `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏` |
| Graph box | An orchestrator: 20x4 columns and rows, rounded border in `help_border`, the project in the top border, then shape and name, then state and age. Dashed when it ended or for `No orchestrator` |
| Graph card | A running agent: 3 rows, rounded border in `help_border`, or in the status color when it waits or needs a check. On the top border the shape, the name in `text` bold and the spawn number in `dimmed`; inside, state and age, then the pull request, or the role in `dimmed` until there is one; on the bottom border a `━` lifeline in the status color. A name that does not fit is cut with `…` |
| Graph row | The same agent on one line: shape, name, short pull request or role, state and age, spawn number. Ended agents are always rows |
| Graph rails | `├─` and `╰─` in `help_border`, `┄` to a line of ended agents. The end of the rail to the selected node is `text` bold |
| Graph ended line | `○ 3 ended`, one per orchestrator, opened with `l`, `Enter` or a click. An ended agent is `○` in `success` when its last status was `done`, in `text` `DIM` otherwise |
| Graph folded tree | One line: shape and name, `+N` for the running agents it hides, a shape for each of the first 12, and `2 waiting` or `1 check` when there are any |
| Graph selection | The border of the node in `text` bold, its line on `highlight_row_bg`. Nodes that a filter leaves out are in `border` |
| Graph details | `Space`. A rounded frame in `help_border`: the name in `header` bold at the top left, the position in `dimmed` at the top right, `Esc closes` at the bottom right. From 120 columns, 48 columns at the right; the graph slides left so the selected tree stays in view. Narrower, a sheet of 11 lines at the bottom that drops from the end. Labels in `dimmed`, values in `text`; a question in `text` bold, its command in `info`, option numbers in `accent` bold. No key in it answers |
| Bot line and agents line | Bot line: fold mark (`▸`/`▾`/space), shape, name, dimmed kind (`foreman` or `chat`), state word (15 cells), note. Cut the note first, then the name, never the state. Under 80 columns, drop the kind word and put an urgent note on its own line. Agents line: `╰─ ` rail in `help_border`, waiting chips first, `orch` and `#pr` dimmed, failing counts in `danger`, overflow as `+N`, parked count at the end. Not selectable; clicking it selects its bot |
| Bot page | A framed list in place of the bot's chat, titled with the numbered parts and their counts, the part on screen in bold and the others `dimmed`, and a framed detail below it titled with the selected row. Memory rows: where the note came from (`you wrote` in `success`, `it noticed` in `text`, `undone` dimmed, `-` when the log has no record), then the note; the frame's right title holds the size against the limit. States are a shape and a word: `◌ watching`, `‖ held`, `‖ paused`, `✗ can't run` in `danger`. Under 80 columns a row takes two lines. A failed change shows `✗ Couldn't ...` in `danger` at the top of the detail, with the key that tries again |
| Web: chat bot question card | A `--waiting` border. Title in bold, `1 of 2 · 4m ago` in `--muted` at its right, `This deletes something.` and the command in `--error` when it deletes, then "Allow once", "Always allow" and "Deny" side by side, or one "Open &lt;name&gt;" button for an agent's question. A line above the buttons says what "Always allow" saves, or why it isn't there ("Always allow" is #325, not built yet). Once the rule is saved, the border and `✓ Allowed, and saved as a rule` are in `--done`, with "Close". Button labels never wrap |
| Card "Needs your answer" | Rounded frame in `accent`, always last above the footer. Title `Needs your answer` in `accent` bold, right title `asked <age> ago, stays until you answer` (narrow: `asked <age> ago`), question in `text` bold, then its text, in `danger` when it deletes something. A chat bot's own question ends with ` y allow once   a always allow   n deny`, the keys in `dimmed` until they work, under a line in `text` that says what `a` saves or why it isn't there (`a` is #324, not built yet); an agent's ends with `Enter go to it and answer there`. With more than one question the right title starts with `1 of 2`. Once a rule is saved, the frame is in `success`, with `✓ Allowed, and saved as a rule` in `success` bold as its title and `3 of 20 allow rules` in `dimmed` at the right |

Square corners mean part of the screen. Rounded corners mean on top of it.

### Keys

`Tab` goes to the next tab only. `F` in Agents goes to Bots (the project's foreman bot, or the first bot that needs you). `i` or `Enter` starts input mode, `?` opens help, `:` the command
palette, `q` quits. In input mode, typed text, `Enter`, `Backspace`, `Tab` and the arrows go to the
agent. Shift+Tab, Page Up, Page Down, Home, End and Delete are dropped today.
`h` and `l` fold and unfold a tree node; in Graph they also close and open a line of ended agents.
`n` goes to the next agent that needs you there, `+` and `-` choose cards or rows, `v` shows one
orchestrator's tree, `Space` shows and hides the details, and `Esc` closes them, then clears the
filter, then shows all trees again.

`dashboard.input_exit_key` leaves input mode. It is `Esc` by default, so `Esc` never reaches the
agent, except in Chat and in a bot's chat (see [design.md](design.md)).

On Bots, `h`/`l` fold and unfold, `H`/`L` fold and unfold all, `Enter` opens a bot or goes to a
selected agent in Agents, `i` opens a chat bot and types to it, `Esc` returns to all bots,
`s`/`p`/`r`/`X` start, pause, resume or stop a foreman bot, `p` and `r` also pause and resume a chat bot, and `u` unparks a selected parked item.
`c` opens the form for a new bot, `e` edits a bot or shows where a foreman bot's settings are, and `D`
removes a chat bot after asking. In a form, `Tab` and `Shift+Tab` change the field, `Space` marks,
`Ctrl+s` saves and `Esc` cancels; letters are text.
An opened chat bot has the keys of Chat, except that `N` starts a new chat. `n` only means deny or
cancel on Bots: with `y` and `a` (#324, not built yet) it answers the "Needs your answer" card of a
chat bot, and without that card all three do nothing. `w` moves the keys between the chat and the bot's
agents, and `o` opens the pull request of the selected agent. `t` opens a chat bot's page on its triggers, where
`j`/`k` select, `p` pauses, `r` resumes or starts the bot's updates, `D` removes after asking, and
`t` or `Esc` goes back to the chat. `1` and `2` change between Triggers and Memory; in Memory, `u`
undoes the newest note while it is selected and `e` opens the file in the editor.

### States

| State | Look |
|---|---|
| Loading | One line in `text` ending in `...`, with a spinner when it can take long. Usage differs today, see [Inconsistencies](#inconsistencies) |
| Empty | One `dimmed` line saying what is missing: `(no agent selected)`, `No quota data` |
| Error | The reason in `danger`, where the content would be, and the key that helps |
| Result of an action | A message in `text` that takes the footer's place for a moment |
| Disconnected or stale | The same content, `dimmed` |
| Ended (the agent's pane is gone) | The row in `dimmed`, and the word "ended" where the status icon would be |
| Too small | One line in `text` that names the size needed and the size there is |
| Damaged bot record | One row at the end named after its folder, with `✗ can't read it` in `danger` and the reason; not counted as needing you, no key acts on it, and the rest stays |

## Web panel

Rows marked `Graph` belong to the Graph tab, whose screen is in
[design.md](design.md#graph-on-the-web-221). Its details (#229) are designed and not built yet.

### Colors

| Token | Value | Use | On `--bg` |
|---|---|---|---|
| `--bg` | `#11131a` | Page and dialogs | |
| `--card` | `#1b1e29` | Cards, controls, agent bubbles, header rule | |
| `--text` | `#e6e8ef` | Text | 15.2:1 |
| `--muted` | `#9aa0b4` | Secondary text, idle | 7.1:1 |
| `--waiting` | `#f5a524` | Needs the user, confirmations, badges | 9.1:1 |
| `--done` | `#3dd68c` | Done, live | 9.9:1 |
| `--working` | `#5b9dff` | Working, selected tab, pressed toggle, links | 6.8:1 |
| `--error` | `#ff6b6b` | Errors, offline | 6.7:1 |

Literals in use without a variable. Reuse these values, don't add near copies:

| Value | Use |
|---|---|
| `#343949` | Border of controls, cards and dialogs; empty part of a bar |
| `#0a0b10` | Conversation background, inline code |
| `#151823` | Code block |
| `#25407a` | The user's bubble |
| `#262a38` | Graph: the dots of the background, 24px apart, and the border of an ended card |
| `#2a2e3d` | Graph: the empty part of a lifeline, the border of the ended stack |
| `#5a627c` | Graph: border of a card under the mouse |
| `#cfe0ff` | Graph: the beads that move along a working agent's edge |

Graph gives each project a hue, so that teams of one project look related. New tokens:

| Token | Value | On `--card` |
|---|---|---|
| `--project-1` | `#b79bff` | 7.2:1 |
| `--project-2` | `#f08bb4` | 7.2:1 |
| `--project-3` | `#5cc9c0` | 8.4:1 |
| `--project-4` | `#d6b27c` | 8.3:1 |

A project's hue comes from a hash of its name, so it is the same on every visit. When two projects on
screen get the same one, the later name takes the next free hue; past four projects, hues repeat. The
hue is decoration: the project's name is always written on the card, and a hue never means a status.

### Type, spacing and shape

- `system-ui` 16px/1.4. Title 1.1rem, secondary text 0.85rem, pill 0.75rem. Terminal output and
  code blocks are `ui-monospace` 12px/1.35. Text fields stay at 16px, so iOS doesn't zoom in.
- Gap 0.5rem, page padding 0.75rem plus the safe area.
- Radius: 8px controls, cards and dialogs; 14px bubbles; 999px pills; 6px code blocks; 4px inline
  code and bars.
- Controls are at least 44px high. In Graph, ended rows and the ended stack are 36px, with 11px between
  them.
- Graph cards: 10px radius for an agent, 12px for an orchestrator.

### Components

| Component | Look |
|---|---|
| Header | Title and a connection pill; Back appears inside an agent |
| Tabs | Equal width, 2px `--working` line under the selected one, count badge in `--waiting` |
| Card | `--card`, 4px left border in the status color |
| Main action | Full-width button at the top of the tab ("New orchestrator", "Start foreman bot") |
| Bot card | `--card`, 4px left border (`--error` for `loop died`, `--waiting` for other bots needing you, else state tone), name, `kind bot · state`, note, optional top-right **Start** or **Resume** |
| Agents row | `<details>` at least 44px high with status counts (`waiting`, `working`, `done`, `check`, `idle`, `ended`, `can't tell`, `parked`) and agent names cut at one line; closed at first, open state kept across refreshes |
| Bot bar | Under the header on a bot's page: a fold button with the state word in its tone, then **Pause** or **Resume**. Unfolded, up to 44% of the screen: **Raw**, **New chat** and the settings in `--muted`. A paused bot adds a notice under the bar |
| Back button with a count | On a bot's page, `←` and the number of other bots that need you in `--waiting`; the arrow alone at zero |
| Toggle | Button with `aria-pressed`; border and text in `--working` when on |
| Notice (`.reason`) | 1px `--waiting` border: a question, a confirmation, or why sending is off |
| Dialog | `--bg`, 1px border, title, notice, then a row of equal buttons with Cancel first |
| Conversation | Bubbles up to 88% wide on `#0a0b10`, newest at the bottom; user at the right |
| Tool call | Collapsed muted line, hidden until Tools is on |
| Composer | Keys, a text field that grows to 30vh, Send |
| New output | Pill over the conversation when the user has scrolled up |
| Graph: orchestrator card | 190x86, on a phone 350 wide. Name in 16px 600 without its `orchestrator-` prefix, then a status shape and `project · status time`, then one small status shape per agent in spawn order. Border 45% project hue; background from 24% to 8% project hue over `--card`. Ended: `#151823`, dashed border, `--muted` text |
| Graph: agent card | 268x70 on `--card`, on a phone 310 wide. Status shape at the left, name in 13.5px 600, spawn number at the top right in `--muted`. Second line: status and time in the status color, then `#418 checks pass`, or the role when there is no PR; failing checks in `--error`. A lifeline along the bottom. Waiting and check: border 60% and background 9% `--waiting` |
| Graph: lifeline | A 3px bar for the orchestrator's life, from its start (or its first agent's, when that is not recorded) to now. The part when the agent ran is in the agent's status color |
| Graph: ended stack | The ended agents of one orchestrator as one `5 ended` button that looks like stacked cards, with `aria-expanded`. Open, it reads `Hide 5 ended` and shows a 36px row for each: shape, name, `ran 42m`, spawn number, 2px lifeline |
| Graph: edge | A 2px curve from orchestrator to agent, project hue to status color. Working: beads move along it. Ended: dashed. Selected: 3px. On a phone, a line down the left with a curved branch to each card |
| Graph: toolbar | Over the graph: Filter, an Ended toggle, and `4 need you` in `--waiting`, hidden at zero |
| Graph: zoom control | `+`, `-` and fit in one column at the bottom right. On a phone, fit only |
| Graph: details | `--bg` with a `#343949` edge: 348px at the right, or on a phone a sheet from the bottom, up to 56% high, with 14px top corners |
| Graph: details action | Full width, `--working` background, `#0a0b10` text. One per panel |

An agent's screen is always, top to bottom: status and toggles, notice or question, conversation,
error, keys, composer.

### States

| State | Look |
|---|---|
| Working | Three pulsing dots in `--working`; still with reduced motion |
| Waiting | The question in a notice, above the conversation |
| Error | Text in `--error` next to the control that failed, with the server's reason |
| Offline | Red pill, a notice with the reason, controls disabled |
| Disabled | 50% opacity |
| Graph: selected | 1px `--text` border with a 1px `--text` ring; the other teams at 34% opacity |
| Graph: does not match the filter | 13% opacity, in the same place |
| Graph: zoomed out below 58% | Cards keep only the shape and a larger name |
| Graph: reduced motion | Beads stand still; cards and the view move without animation |

## Status colors

| Status | Terminal | Web |
|---|---|---|
| Working | `info` | `--working` |
| Waiting | `accent` | `--waiting` |
| Check | `warning` | `--waiting` |
| Done | `success` | `--done` |
| Idle | `dimmed` | `--muted` |

Color never stands alone: the status is also written or has an icon. A node in the terminal Graph is one
cell wide, so it takes a fixed shape and not the configured `status_icons`, which can be two cells wide:
`●` working, `◆` waiting, `▲` check, `✓` done, `◌` idle, `○` ended. The web Graph draws the same shapes.

On Bots, every state pairs its shape, word and color:

| Shape | Words | Color |
|---|---|---|
| `◆` | waiting | `accent` |
| `●` | working, running | `info` |
| `✓` | done | `success` |
| `✗` | loop died, can't read it, not started, chat ended | `danger` |
| `‖` | paused | `warning` |
| `◌` | idle, sleeping | `text` |
| `○` | stopping, stopped, starting, not running, can't tell, ended, parked | `dimmed` |

## Inconsistencies

What new work follows where the code has two ways. Nothing here asks for a change to old screens.

| Today | Follow |
|---|---|
| Confirmations end in `yes / no` (kill, approve) or in `y remove  n cancel` (remove, pickers) | `y remove  n cancel`: it names the action |
| Loading text is in `text` and ends in `...` (web panel popup), or in `dimmed` and ends in `…` (``Running `cmd`…`` and `refreshing…` in Usage) | `text` and `...` |
| Cut text ends in `…` or `...` | `…` |
| The footer is cut mid-word when it doesn't fit (`Tab Worktre? Help` at 120 columns) | Most needed keys first, few enough to fit |
| The header tip is drawn over the tabs in a narrow window | Tabs win: no tip on a tab that has to work narrow |
| Default `dimmed` has about 3:1 contrast (3.4 on `#1e1e2e`, 3.2 on white) | `text` for anything the user must read |
| Web `check` and `waiting` share a color; the terminal splits them | Each surface keeps its own |

## Do and don't

- Do say why something failed and give one key or button to go on.
- Do fold to one line and let the person unfold.
- Do show in both the panel and the footer when typing goes to an agent.
- Do put the consequence in a confirmation, not only the question.
- Do say what is lost before asking, and leave out the keys when the whole question can't be shown.
- Don't move or resize the screen when another bot needs you.
- Don't redraw what an agent already draws in its own pane.
- Do say on the card what "Always allow" saves, before the key or button is pressed.
- Don't let "Always allow" save more than the same command in the same folder, and don't offer it for a
  command that deletes. It is designed and not built yet, see [Always allow](design.md#always-allow-324-325).
- Don't use color as the only sign, or an animation without a still version.
