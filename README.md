<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="meta/logo-dark.svg">
    <img src="meta/logo.svg" alt="workmux icon" width="300">
  </picture>
</p>

<p align="center">
  <strong>Parallel development in tmux* with git worktrees</strong>
</p>

<p align="center">
  <a href="https://workmux.dev/"><strong>📖 Documentation</strong></a> ·
  <a href="#installation">Install</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#commands">Commands</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

---

Giga opinionated zero-friction workflow tool for managing
[git worktrees](https://git-scm.com/docs/git-worktree) and tmux windows as
isolated development environments. Perfect for running multiple AI agents in
parallel without conflict.

**Philosophy**: Build on tools you already use. tmux/zellij/kitty/etc. for
windowing, git for worktrees, your agent for coding - workmux ties them together.

<sup><sub>\* Also supports
<a href="https://workmux.dev/guide/kitty">kitty</a>,
<a href="https://workmux.dev/guide/wezterm">WezTerm</a>, and
<a href="https://workmux.dev/guide/zellij">Zellij</a> as alternative
backends.</sub></sup>

📖 **New to workmux?** Read the
[introduction blog post](https://raine.dev/blog/introduction-to-workmux/) for a
quick overview.

![workmux screenshot](https://raw.githubusercontent.com/raine/workmux/refs/heads/main/meta/screenshot_20260329_165534.webp)

<a href="https://aventasks.dev/">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://aventasks.dev/readme/aven-banner-dark.webp">
    <img src="https://aventasks.dev/readme/aven-banner-light.webp" alt="aven: one task queue for you and your coding agents" width="100%">
  </picture>
</a>

<sub>Also from the author of workmux: <a href="https://aventasks.dev/"><b>aven</b></a>, one
queue for every project, with a keyboard-driven TUI for you and a CLI for your
agents.</sub>

## Why workmux?

**Parallel workflows.** Work on multiple features the same time, each with its
own AI agent. No stashing, no branch switching, no conflicts.

**One window per task.** A natural mental model. Each has its own terminal
state, editor session, dev server, and AI agent. Context switching is switching
tabs.

**Automated setup.** New worktrees start broken (no `.env`, no `node_modules`,
no dev server). workmux can copy config files, symlink dependencies, and run
install commands on creation.

**One-command cleanup.** `workmux merge` handles the full lifecycle: merge the
branch, delete the worktree, close the tmux window, remove the local branch.

**Terminal workflow.** Build on your terminal setup instead of yet another
agentic GUI that won't exist next year. If you don't have one yet, tmux might be
worth picking up.

New to worktrees? See [Why git worktrees?](#why-git-worktrees)

## Features

- Create git worktrees with matching tmux windows in a single command (`add`)
- Merge branches and clean up everything (worktree, tmux window, branches) in
  one command (`merge`)
- [Dashboard](#workmux-dashboard) for monitoring agents, reviewing changes, and
  sending commands
- [Sidebar](https://workmux.dev/guide/sidebar/) for a persistent,
  at-a-glance view of all agents across tmux windows or Zellij tabs
- [Delegate tasks to worktree agents](#delegating-tasks-with-worktree) with the
  `/worktree` skill
- [Display agent status in tmux window names](#agent-status-tracking)
- Automatically set up your preferred tmux pane layout (editor, shell, watchers,
  etc.)
- Run post-creation hooks (install dependencies, setup database, etc.)
- Copy or symlink configuration files (`.env`, `node_modules`) into new
  worktrees
- [Sandbox agents](#sandbox) in containers or VMs for enhanced security
- [Run agents on a remote server](https://workmux.dev/guide/remote/)
  over SSH while others stay local
- [Automatic branch name generation](#automatic-branch-name-generation) from
  prompts using LLM
- Shell completions

## What people say

- *"I've been using (and loving) workmux which brings together tmux, git
  worktrees, and CLI agents into an opinionated workflow."* -
  [Coolin96 on Hacker News](https://news.ycombinator.com/item?id=46029809)
- *"Thank you so much for your work with workmux! It's a tool I've been wanting
  to exist for a long time."* -
  [rstacruz on GitHub](https://github.com/raine/workmux/issues/2)
- *"It's become my daily driver - the perfect level of abstraction over tmux +
  git, without getting in the way or obscuring the underlying tooling."* -
  [cisaacstern on GitHub](https://github.com/raine/workmux/issues/33)
- *"I have to mention workmux at every opportunity because it's the perfect glue
  between worktrees, agents and tmux windows."* -
  [dedbrizz on Threads](https://www.threads.com/@dedbrizz/post/DVt1DtLkr_l)
- *"Since I discovered workmux I'm cooking. Amazing parallel-agent driver if you
  like tmux and want to keep your config."* -
  [MatijaSosic on X](https://x.com/MatijaSosic/status/2080022087281127659)
- *"Using workmux with a well-configured tmux has been a breath of fresh air"* -
  [sbeirakh_il on X](https://x.com/sbeirakh_il/status/2080279929778733305)
- *"I've been using it for about a month now, and it's been nothing but
  great."* -
  [gabrielrockson_ on X](https://x.com/gabrielrockson_/status/2080386326566736189)
- *"I still don't see the need for Herdr. Workmux adds busy/question/done
  status, manages worktrees by itself, and etc. It lives on an already existing
  tmux setup."* -
  [13hcoks on X](https://x.com/13hcoks/status/2080278051309355485)
- *"workmux is fantastic. nothing too fancy, solves a real problem and stays in
  TMUX ❤️"* -
  [devopstoolbox on X](https://x.com/devopstoolbox/status/2094442083717390547)
- *"Workmux is fantastic if you're mostly terminal bound."* -
  [cody1786 on X](https://x.com/cody1786/status/2033959173361213870)
- *"Want modern terminal workspace features without abandoning your setup?
  Here is how to keep Tmux and boost your workflow using Workmux."* -
  [Sam Natale on YouTube](https://www.youtube.com/watch?v=ww1wykxJps8)

## Community videos

Some kind people have made videos about workmux on YouTube. If you're looking
for a demo, check them out.

<table>
  <tr>
    <td width="33%">
      <a href="https://www.youtube.com/watch?v=ww1wykxJps8"><img src="https://raw.githubusercontent.com/raine/workmux/refs/heads/main/docs/src/assets/videos/ww1wykxJps8.webp" alt="Tmux is Still Better Than Herdr (Here's Why)"></a><br>
      <a href="https://www.youtube.com/watch?v=ww1wykxJps8">Tmux is Still Better Than Herdr (Here's Why)</a><br>
      Sam Natale
    </td>
    <td width="33%">
      <a href="https://www.youtube.com/watch?v=7uumknh43rM"><img src="https://raw.githubusercontent.com/raine/workmux/refs/heads/main/docs/src/assets/videos/7uumknh43rM.webp" alt="I Don't Want a New Terminal. I Want THIS for Tmux."></a><br>
      <a href="https://www.youtube.com/watch?v=7uumknh43rM">I Don't Want a New Terminal. I Want THIS for Tmux.</a><br>
      DevOps Toolbox
    </td>
    <td width="33%">
      <a href="https://www.youtube.com/watch?v=0RGyt3EDP-E"><img src="https://raw.githubusercontent.com/raine/workmux/refs/heads/main/docs/src/assets/videos/0RGyt3EDP-E.webp" alt="Tmux Didn't Need a Replacement, It Needed Workmux"></a><br>
      <a href="https://www.youtube.com/watch?v=0RGyt3EDP-E">Tmux Didn't Need a Replacement, It Needed Workmux</a><br>
      Seth Phaeno
    </td>
  </tr>
</table>

## Installation

**Official sources:** [github.com/raine/workmux](https://github.com/raine/workmux)
and [workmux.dev](https://workmux.dev/). This project is not affiliated
with workmux.com.

### Bash YOLO

```bash
curl -fsSL https://raw.githubusercontent.com/raine/workmux/main/scripts/install.sh | bash
```

### Homebrew (macOS/Linux)

```bash
brew install raine/workmux/workmux
```

<details>
<summary>Other methods (Cargo, mise, Nix)</summary>

**Cargo** (requires [rustup](https://rustup.rs/)):

```bash
cargo install workmux
```

**mise:**

```bash
mise use -g cargo:raine/workmux
```

**Nix** ([flake and home-manager setup](https://workmux.dev/guide/nix)):

```bash
nix profile install github:raine/workmux
```

</details>

---

For manual installation, see
[pre-built binaries](https://github.com/raine/workmux/releases/latest).

## Quick start

<!-- prettier-ignore -->
> [!NOTE]
> workmux requires a terminal multiplexer. Make sure you have
> [tmux](https://github.com/tmux/tmux) (or
> [WezTerm](https://raine.github.io/workmux/guide/wezterm) /
> [Kitty](https://raine.github.io/workmux/guide/kitty) /
> [Zellij](https://raine.github.io/workmux/guide/zellij)) installed and running
> before you start. See [My tmux setup](https://raine.dev/blog/my-tmux-setup/)
> if you need a starting point.

1. **Initialize configuration (optional)**:

   ```bash
   workmux init
   ```

   This creates a `.workmux.yaml` file to customize your workflow (pane layouts,
   setup commands, file operations, etc.). workmux works out of the box with
   sensible defaults, so this step is optional.

2. **Create a new worktree and tmux window**:

   ```bash
   workmux add new-feature
   ```

   This will:
   - Create a git worktree at
     `<project_root>/../<project_name>__worktrees/new-feature`
   - Copy config files and symlink dependencies (if
     [configured](#file-operations))
   - Run any [`post_create`](#lifecycle-hooks) setup commands
   - Create a tmux window named `wm-new-feature` (the prefix is configurable)
   - Set up your configured or the default tmux pane layout
   - Automatically switch your tmux client to the new window

3. **Do your thing**

4. **Finish and clean up**

   **Local merge:** Run `workmux merge` to merge into the base branch and clean
   up in one step.

   **PR workflow:** Push and open a PR. After it's merged, run `workmux remove`
   to clean up.

## Configuration

workmux uses a two-level configuration system:

- **Global** (`~/.config/workmux/config.yaml`): Personal defaults for all
  projects
- **Project** (`.workmux.yaml`): Project-specific overrides

Project settings override global settings. When you run workmux from a
subdirectory, it walks upward to find the nearest `.workmux.yaml`, allowing
nested configs for monorepos. See the
[Monorepos guide](https://workmux.dev/guide/monorepos#nested-configuration)
for details. For hook lists (`post_create`, `pre_merge`, `pre_remove`) and file
operation lists (`files.copy`, `files.symlink`), you can use `"<global>"` to
include global values alongside project-specific ones. Other settings like
`panes` are replaced entirely when defined in the project config.

### Global configuration example

`~/.config/workmux/config.yaml`:

```yaml
nerdfont: true # Enable nerdfont icons (prompted on first run)
merge_strategy: rebase # Make workmux merge do rebase by default
merge_keep: true # Keep worktree, window, and branch after merge by default
confirm_unmerged_removal: false # Remove unmerged branches without confirmation
agent: claude

panes:
  - command: <agent> # Start the configured agent (e.g., claude)
    focus: true
  - split: horizontal # Second pane with default shell
```

### Project configuration example

`.workmux.yaml`:

```yaml
post_create:
  - '<global>'
  - mise use

files:
  symlink:
    - '<global>' # Include global symlinks (node_modules)
    - .pnpm-store # Add project-specific symlink

panes:
  - command: pnpm install
    focus: true
  - command: <agent>
    split: horizontal
  - command: pnpm run dev
    split: vertical
```

For a real-world example, see
[workmux's own `.workmux.yaml`](https://github.com/raine/workmux/blob/main/.workmux.yaml).

### Per-project user overrides (`projects:`)

To keep machine-specific overrides out of a repository's tracked `.workmux.yaml`,
add a `projects:` map to `~/.config/workmux/config.yaml`. `projects:` is
user-only; if placed in a repo's `.workmux.yaml`, it is ignored with a warning.

Keys may be:

- An origin slug (`owner/repo`, case-insensitive) — matches every clone and
  linked worktree of that repository.
- A path starting with `/`, `~`, or `./` (relative to the directory
  containing `config.yaml`) — matched against the canonical main worktree root
  (covers all linked worktrees of that checkout) and takes precedence over a
  slug key when both match.

```yaml
projects:
  acme/widget:
    codemaxxing:
      enabled: true
      accept:
        - my-tool
      deny:
        - name: dangerous-cmd
          pattern: dangerous-cmd
    foreman:
      policy_command: ~/bin/my-policy
      max_orchestrators: 4
      cycle_interval: 30s
  ~/src/widget-special:
    foreman:
      max_orchestrators: 1
```

Each matching entry supports `codemaxxing` (`enabled`, `accept`, `deny`, `env`,
`guards`) and `foreman` (`policy_command`, `max_orchestrators`,
`cycle_interval`, `boundary_poll`, `handover_timeout`, `idle_after`,
`digest_at`, `window`, `watchdog_interval`, `policy_timeout`, `breaker`,
`thrash`):

- User `projects.<key>` values win over the repo's `.workmux.yaml` and top-level
  global defaults.
- `codemaxxing.accept` and `codemaxxing.deny` are additive
  (`global + repo + projects.<key>`).
- Global `codemaxxing: true` cannot be opted out by `projects.<key>.codemaxxing.enabled: false`.
- The runtime toggle (`workmux codemaxxing on/off`) continues to override config files.
- `foreman.policy_command` remains user-only: ignored with a warning in
  `.workmux.yaml`, and honored from `~/.config/workmux/config.yaml` (top-level
  or under `projects.<key>`). See [Foreman bots](#foreman-bots).

### Configuration options

Most options have sensible defaults. You only need to configure what you want to
customize.

#### Basic options

| Option           | Description                                                                                           | Default                     |
| ---------------- | ----------------------------------------------------------------------------------------------------- | --------------------------- |
| `main_branch`    | Branch to merge into                                                                                  | Auto-detected               |
| `base_branch`    | Default base ref for new worktrees, or `auto` for the effective main branch                           | Current branch              |
| `worktree_dir`   | Directory for worktrees (absolute or relative). Supports `~` and `{project}`.                         | `<project>__worktrees/`     |
| `window_prefix`    | Prefix for tmux window/session names. Supports `{project}`.                                           | `wm-`                       |
| `mode`             | Tmux mode (`window` or `session`)                                                                     | `window`                    |
| `default_session`  | Session to return to when a workmux session closes (session mode)                                     | Previous session            |
| `parent_session`   | Session for new window-mode agent windows ([docs](https://workmux.dev/reference/commands/add/))       | Current session             |
| `window_placement` | New tmux window placement (`after_current` or `rightmost`)                                            | `after_current`             |
| `agent`            | Default agent for `<agent>` placeholder                                                               | `claude`                    |
| `agents`         | Named agent commands ([docs](https://workmux.dev/guide/agents#named-agents), global-only)       | `{}`                        |
| `merge_strategy`           | Default merge strategy (`merge`, `rebase`, `squash`)                                                  | `merge`                     |
| `merge_keep`               | Keep resources after `workmux merge` by default                                                       | `false`                     |
| `confirm_unmerged_removal` | Confirm before deleting branches with commits not merged into their base                               | `true`                      |
| `theme`                    | Dashboard color scheme ([custom colors](https://workmux.dev/guide/configuration#custom-colors)) | `default` (auto dark/light) |

Set `base_branch: auto` to create independent work streams from each repository's
effective main branch. Workmux uses configured `main_branch`, then the local
`origin/HEAD`, `main`, or `master`. Detection uses local Git state and does not
fetch. Omitting `base_branch` continues to create branches from the checked-out
branch.

#### Naming options

| Option            | Description                                 | Default |
| ----------------- | ------------------------------------------- | ------- |
| `worktree_naming` | How to derive names from branches           | `full`  |
| `worktree_prefix` | Prefix for worktree directories and windows | none    |

`worktree_naming` strategies:

- `full`: Use the full branch name (slashes become dashes)
- `basename`: Use only the part after the last `/` (e.g., `prj-123/feature` →
  `feature`)

#### Panes

Define your multiplexer pane layout with the `panes` array. For multiple windows in
session mode, use [`windows`](#multiple-windows-per-session) instead (they are
mutually exclusive).

```yaml
panes:
  - command: <agent>
    name: agent
    focus: true
  - command: npm run dev
    name: dev
    split: horizontal
    size: 15
```

Each pane supports:

| Option       | Description                                                                  | Default          |
| ------------ | ---------------------------------------------------------------------------- | ---------------- |
| `name`       | Pane display name (currently applied by the Zellij backend)                  | ---              |
| `command`    | Command to run (see [agent placeholders](#agent-placeholders))               | Shell            |
| `focus`      | Whether this pane receives focus                                             | `false`          |
| `zoom`       | Zoom pane to fullscreen (implies `focus: true`)                              | `false`          |
| `split`      | Split direction (`horizontal` or `vertical`)                                 | ---              |
| `size`       | Absolute size in lines/cells                                                 | 50%              |
| `percentage` | Size as percentage (1-100)                                                   | 50%              |
| `target`     | 0-based pane index to split from; defaults to most recent pane               | most recent pane |

Use `target` when you want to split something other than the pane that was just
created. The target must reference an earlier pane in the same layout.

```yaml
panes:
  - command: nvim
    focus: true
  - command: pnpm install && pnpm run dev
    split: vertical
    size: 15
  - command: <agent>
    split: horizontal
    target: 0
```

This creates three panes: `nvim` is at the top left, the agent is to its right,
and the dev server spans the bottom.

##### Agent placeholders

- `<agent>`: resolves to the configured agent (from `agent` config or `--agent`
  flag)

Built-in agents (`claude`, `gemini`, `agy`, `codex`, `copilot`, `opencode`, `kiro-cli`,
`vibe`, `pi`, `omp`, `grok`) are auto-detected when used as literal commands and receive prompt
injection automatically, without needing the `<agent>` placeholder or a matching
`agent` config:

```yaml
panes:
  - command: 'claude --dangerously-skip-permissions'
    focus: true
  - command: 'codex --yolo'
    split: vertical
```

Each agent receives the prompt (via `-p`/`-P`/`-e`) using the correct format for
that agent. Auto-detection matches the executable name regardless of flags or
path.

Antigravity CLI support covers command detection, prompt injection, and status
tracking via lifecycle hooks installed by `workmux setup`.

#### Named layouts

Define reusable pane arrangements in the `layouts` map and select one at
add-time with `-l/--layout`:

```yaml
layouts:
  design:
    panes:
      - command: <agent>
        focus: true
      - command: <agent:codex>
        split: vertical
  review:
    panes:
      - command: <agent>
```

```bash
workmux add my-feature -l design
```

When `-l` is used, the layout's `panes` replace the top-level `panes` for that
worktree. All other config (hooks, files, agent, etc.) comes from the top-level
as usual. The `-l` flag cannot be combined with `--agent`.

#### File operations

New worktrees are clean checkouts with no gitignored files (`.env`,
`node_modules`, etc.). Use `files` to automatically copy or symlink what each
worktree needs:

```yaml
files:
  copy:
    - .env
  symlink:
    - .next/cache # Share build cache across worktrees
```

Both `copy` and `symlink` accept glob patterns.

To re-apply file operations to an existing worktree (e.g., after updating the
config), run `workmux sync-files` from inside the worktree. Use `--all` to sync
all worktrees at once.

#### Lifecycle hooks

Run commands at specific points in the worktree lifecycle, such as installing
dependencies or running database migrations. All hooks run with the **worktree
directory** as the working directory (or the nested config directory for
[nested configs](https://workmux.dev/guide/monorepos#nested-configuration))
and receive environment variables: `WM_HANDLE`, `WM_WORKTREE_PATH`,
`WM_PROJECT_ROOT`, `WM_CONFIG_DIR`.

`hook_shell` is an argv list containing the executable followed by its
arguments. Workmux appends each hook command as the final argument. It defaults
to `["bash", "-c"]` for compatibility. Machine-specific paths belong in global
configuration:

```yaml
hook_shell: ["/opt/homebrew/bin/bash", "-c"]
```

A project can override the complete argv, or inherit the global value by
omitting `hook_shell`. The argv must contain a non-empty executable. Shell flags
and error handling apply only when included explicitly.

`WM_PROJECT_ROOT` points to the repository's main worktree, regardless of where
the selected config is stored. `WM_CONFIG_DIR` points to the corresponding
config directory in the new worktree, which may differ from `WM_WORKTREE_PATH`
when using nested configs.

| Hook          | When it runs                                      | Additional env vars                  |
| ------------- | ------------------------------------------------- | ------------------------------------ |
| `post_create` | After worktree creation, before tmux window opens | —                                    |
| `pre_merge`   | Before merging (aborts on failure)                | `WM_BRANCH_NAME`, `WM_TARGET_BRANCH` |
| `pre_remove`  | Before worktree removal (aborts on failure)       | —                                    |

Example:

```yaml
post_create:
  - direnv allow

pre_merge:
  - just check
```

In Node.js projects, `pre_remove` defaults to a fast `node_modules` cleanup, and
defining your own commands replaces that default. Use
`"<cleanup-node-modules>"` to keep it:

```yaml
pre_remove:
  - cp -r test-results/ "$WM_PROJECT_ROOT/artifacts/$WM_HANDLE/"
  - "<cleanup-node-modules>"
```

#### Agent status icons

Customize the icons shown in tmux window names:

```yaml
status_icons:
  working: '🤖' # Agent is processing
  waiting: '💬' # Agent needs input (auto-clears on focus)
  done: '✅' # Agent finished (auto-clears on focus)
  idle: '💤' # An orchestrator whose turn ended (dashboard, sidebar, status)
```

Agents in "working" status that produce no pane output for 10 seconds are
automatically detected as interrupted.

Set `status_format: false` to disable automatic tmux format modification

#### Default behavior

- Worktrees are created in `<project>__worktrees` as a sibling directory to your
  project by default
- If no `panes` configuration is defined, workmux provides opinionated defaults:
  - For projects with a `CLAUDE.md` file: Opens the configured agent (see
    `agent` option) in the first pane, defaulting to `claude` if none is set.
  - For all other projects: Opens your default shell.
  - Both configurations include a second pane split horizontally
- `post_create` commands are optional and only run if you configure them

### Automatic setup with panes

Use the `panes` configuration to automate environment setup. Unlike
`post_create` hooks which must finish before the tmux window opens, pane
commands execute immediately _within_ the new window.

This can be used for:

- **Installing dependencies**: Run `npm install` or `cargo build` in a focused
  pane to monitor progress.
- **Starting services**: Launch dev servers, database containers, or file
  watchers automatically.
- **Running agents**: Initialize AI agents with specific context.

Since these run in standard tmux panes, you can interact with them (check logs,
restart servers) just like a normal terminal session.

Running dependency installation (like `pnpm install`) in a pane command rather
than `post_create` has a key advantage: you get immediate access to the tmux
window while installation runs in the background. With `post_create`, you'd have
to wait for the install to complete before the window even opens. This also
means AI agents can start working immediately in their pane while dependencies
install in parallel.

```yaml
panes:
  # Pane 1: Install dependencies, then start dev server
  - command: pnpm install && pnpm run dev

  # Pane 2: AI agent
  - command: <agent>
    split: horizontal
    focus: true
```

### Directory structure

Here's how workmux organizes your worktrees by default:

```
~/projects/
├── my-project/               <-- Main project directory
│   ├── src/
│   ├── package.json
│   └── .workmux.yaml
│
└── my-project__worktrees/    <-- Worktrees created by workmux
    ├── feature-A/            <-- Isolated workspace for 'feature-A' branch
    │   ├── src/
    │   └── package.json
    │
    └── bugfix-B/             <-- Isolated workspace for 'bugfix-B' branch
        ├── src/
        └── package.json
```

Each worktree is a separate working directory for a different branch, all
sharing the same git repository. This allows you to work on multiple branches
simultaneously without conflicts.

You can customize the worktree directory location using the `worktree_dir`
configuration option (see [Configuration options](#configuration-options)).
The value supports `~` for the home directory and a `{project}` placeholder
that resolves to the main worktree's directory name. This lets a single
global config namespace every repo's worktrees under one root, e.g.
`worktree_dir: ~/.workmux/{project}`.

### Shell alias (recommended)

For faster typing, alias `workmux` to `wm`:

```bash
alias wm='workmux'
```

## Commands

- [`add`](#workmux-add-branch-name) - Create a new worktree and tmux window
- [`merge`](#workmux-merge-branch-name) - Merge a branch and clean up everything
- [`rebase`](#workmux-rebase-name) - Rebase a worktree branch onto its base branch
- [`remove`](#workmux-remove-name-alias-rm) - Remove worktrees without merging
- [`list`](#workmux-list) - List all worktrees with status
- [`open`](#workmux-open-name) - Open a tmux window for an existing worktree
- [`close`](#workmux-close-name) - Close a worktree's tmux window (keeps
  worktree)
- [`resurrect`](#workmux-resurrect) - Restore agent windows after a crash
- [`path`](#workmux-path-name) - Get the filesystem path of a worktree
- [`dashboard`](#workmux-dashboard) - Show TUI dashboard of all active agents
- [`sidebar`](#workmux-sidebar) - Toggle a compact agent status sidebar in tmux, Zellij or Rex
- [`reap-agents`](#workmux-reap-agents) - Exit tracked agent processes older than a threshold
- [`config edit`](#workmux-config-edit) - Edit the global configuration file
- [`init`](#workmux-init) - Generate configuration file
- [`sandbox`](#workmux-sandbox) - Manage sandbox backends (container/Lima)
- [`claude prune`](#workmux-claude-prune) - Clean up stale Claude Code entries
- [`completions`](#workmux-completions-shell) - Generate shell completions
- [`docs`](#workmux-docs) - Show detailed documentation
- [`bot`](#workmux-bot) - Create and manage bots (including [foreman bots](#foreman-bots))

### `workmux add <branch-name>`

Creates a new git worktree with a matching tmux window and switches you to it
immediately. If the branch doesn't exist, it will be created automatically.

- `<branch-name>`: Name of the branch to create or switch to, a remote branch
  reference (e.g., `origin/feature-branch`), or a GitHub fork reference (e.g.,
  `user:branch`). Remote and fork references are automatically fetched and
  create a local branch with the derived name. Fork references derive the local
  branch as `user-branch` (e.g., `someuser:feature` creates local branch
  `someuser-feature`). Optional when using `--pr`.

#### Options

- `--repo <path>`: Create the worktree in this repository instead of the current
  directory's.
- `--base <branch|commit|tag>`: Specify a base branch, commit, or tag to branch
  from when creating a new branch. Overrides `base_branch` config. The config
  value `auto` uses the effective main branch. Without either setting, workmux
  uses the currently checked out branch.
- `--pr <number|url>`: Checkout a GitHub pull request by its number or full URL
  into a new worktree.
  - Requires the `gh` command-line tool to be installed and authenticated.
  - URLs use the form `https://github.com/<owner>/<repository>/pull/<number>`.
  - The local branch name defaults to the PR's head branch name, but can be
    overridden (e.g., `workmux add custom-name --pr 123`).
  - If that local branch already exists and has no worktree, it is reused.
- `-A, --auto-name`: Generate branch name from prompt using LLM. See
  [Automatic branch name generation](#automatic-branch-name-generation).
- `--name <name>`: Override the worktree directory and tmux window name. By
  default, these are derived from the branch name (slugified). Cannot be used
  with multi-worktree generation (`--count`, `--foreach`, or multiple
  `--agent`).
- `-b, --background`: Create the tmux window in the background without switching
  to it. Useful with `--prompt-editor`.
- `--remote [<name>]`: Create the workspace on a
  [remote server](https://workmux.dev/guide/remote/). The name is
  optional when `placement` names a remote or only one is configured. Put the
  branch name first: `workmux add my-branch --remote`.
- `--local`: Create the workspace locally even when `placement` names a remote.
- `-w, --with-changes`: Move uncommitted changes from the current worktree into
  the new worktree. The new branch starts from the current HEAD, and prompt and
  agent options apply as usual. If the changes cannot be applied, the new
  worktree is removed and the changes are restored.
- `--patch`: Interactively select which hunks to move (requires
  `--with-changes`, can't be combined with `-u`). Hunks you leave out stay in
  the current worktree.
- `-u, --include-untracked`: Also move untracked files (requires
  `--with-changes`). By default, only staged and modified tracked files are
  moved.
- `-p, --prompt <text>`: Provide an inline prompt that will be automatically
  passed to AI agent panes.
- `-P, --prompt-file <path>`: Provide a path to a file whose contents will be
  used as the prompt.
- `-e, --prompt-editor`: Open your `$EDITOR` (or `$VISUAL`) to write the prompt
  interactively.
- `--prompt-file-only`: Write the prompt file to the worktree without injecting
  it into agent commands. No agent pane is required. Useful when your editor has
  an embedded agent that reads `.workmux/PROMPT-*.md` directly.
- `-l, --layout <name>`: Use a named pane layout from config instead of the
  default panes. Cannot be combined with `--agent`.
- `-a, --agent <name>`: The agent(s) to use for the worktree(s). Can be
  specified multiple times to generate a worktree for each agent. Overrides the
  `agent` from your config file.
- `-W, --wait`: Block until the created tmux window is closed. Useful for
  scripting when you want to wait for an agent to complete its work. The agent
  can signal completion by running `workmux remove --keep-branch`.
- `-o, --open-if-exists`: If a worktree for the branch already exists, open it
  instead of failing. Similar to `tmux new-session -A`. Useful when you don't
  know or care whether the worktree already exists.
- `-s, --session`: Create a tmux session instead of a window. See
  [Session mode](#session-mode) for details.
- `--dry-run`: Print the resolved worktree path, branch, base, multiplexer
  target, file operations, and post-create hooks without creating or modifying
  anything.
- `--headless`: Create the worktree, apply file operations, and run
  `post_create` hooks without requiring or creating a multiplexer target.
- `--json`: Emit a versioned provisioning receipt on stdout. Requires
  `--headless`. Hook output and diagnostics use stderr.
- `--config <path>`: Use an alternate config file for this invocation. Still
  merges with global config.
- `--fork`: Fork the last conversation from the current worktree into the new
  one. The agent resumes with the forked conversation context. Use
  `--fork=<session-id>` to fork a specific session (prefix matching supported).
  Supports Claude Code and Codex.

#### Skip options

These options allow you to skip expensive setup steps when they're not needed
(e.g., for documentation-only changes):

- `-H, --no-hooks`: Skip running `post_create` commands
- `-F, --no-file-ops`: Skip file copy/symlink operations (e.g., skip linking
  `node_modules`)
- `-C, --no-pane-cmds`: Skip executing pane commands (panes open with plain
  shells instead)

#### What happens

1. Determines the **handle** for the worktree by slugifying the branch name
   (e.g., `feature/auth` becomes `feature-auth`). This can be overridden with
   the `--name` flag.
2. Creates a git worktree at `<worktree_dir>/<handle>` (the `worktree_dir` is
   configurable and defaults to a sibling directory of your project)
3. Runs any configured file operations (copy/symlink)
4. Executes `post_create` commands if defined (runs before the tmux window
   opens, so keep them fast)
5. Creates a new tmux window named `<window_prefix><handle>` (e.g.,
   `wm-feature-auth` with `window_prefix: wm-`)
6. Sets up your configured tmux pane layout
7. Automatically switches your tmux client to the new window

In tmux window mode without `--parent-session`, `$TMUX_PANE` identifies the
calling pane and its parent session. When `$TMUX_PANE` is absent or stale,
workmux uses live pane working directories when their closest matches identify
one session. A tmux server with one session is the final fallback. Remaining
ambiguity requires `--parent-session <name>`. The working directory selects the
Git repository and only provides conservative evidence for tmux placement.

To keep agent windows out of the session you work in, set `parent_session` in the
global or project config:

```yaml
parent_session: agents
```

Window-mode `workmux add` then creates windows in that session, creating it if
needed. `--parent-session` overrides it, and session mode ignores it.
`workmux open` uses it only for worktrees with no remembered parent session.

#### Headless provisioning

Automation can provision a fully configured worktree without asking workmux to
manage its terminal process:

```bash
workmux add suba-parser-a1b2c3d4 \
  --name suba-parser-a1b2c3d4 \
  --headless \
  --json
```

The command creates or checks out the local branch, applies configured file
operations, and runs `post_create` hooks. It does not inspect or create mux
sessions, windows, panes, layouts, or pane commands. The JSON receipt includes
`schema_version`, `handle`, `branch`, absolute `worktree_path`, absolute
`working_directory`, `base_branch`, and `post_create_hooks_run`.

Headless worktrees persist until removed with `workmux remove <handle>`. A later
`workmux open <handle>` attaches a workmux-managed multiplexer target. Headless
branch arguments are local branch names; remote branch syntax is rejected.
`--pr <number|url>` checks out a pull or merge request the same way as without
`--headless`: the PR's head branch becomes the local branch unless a branch
name is given, and the PR's target branch is the base. PR details print to
stderr, so `--json` stdout contains only the receipt. Prompt, rescue,
multi-worktree, sandbox, wait, dry-run, and mux-specific options are not
accepted with `--headless`.

#### Examples

##### Basic usage

```bash
# Create a new branch and worktree
workmux add user-auth

# Use an existing branch
workmux add existing-work

# Create a new branch from a specific base
workmux add hotfix --base production

# Create a worktree from a remote branch (creates local branch "user-auth-pr")
workmux add origin/user-auth-pr

# Remote branches with slashes work too (creates local branch "feature/foo")
workmux add origin/feature/foo

# Preview the resolved plan without creating anything
workmux add feature/parallel-task --dry-run

# Create a worktree in the background without switching to it
workmux add feature/parallel-task --background

# Use a custom name for the worktree directory and tmux window
workmux add feature/long-descriptive-branch-name --name short

# Open existing worktree if it exists, create if it doesn't (idempotent)
workmux add my-feature -o
```

##### Checking out pull requests and fork branches

```bash
# Checkout PR #123. The local branch will be named after the PR's branch.
workmux add --pr 123

# Checkout a pull request from its full GitHub URL with a custom local branch
workmux add --pr https://github.com/raine/workmux/pull/456 fix/api-bug

# Checkout a fork branch using GitHub's owner:branch format (copy from GitHub UI)
# Creates local branch "someuser-feature-branch" tracking the fork
workmux add someuser:feature-branch
```

##### Moving changes to a new worktree

```bash
# Move uncommitted changes to a new worktree (including untracked files)
workmux add feature/new-thing --with-changes -u

# Move only staged/modified files (not untracked files)
workmux add fix/bug --with-changes

# Interactively select which changes to move
workmux add feature/partial --with-changes --patch

# Move the changes and hand them to an agent with a prompt
workmux add feature/new-thing -w -u -p "Finish the login form and add tests"
```

`--with-changes` creates a single worktree from the current HEAD, so it can't be
combined with `--base`, `--pr`, `--count`, `--foreach`, several `--agent` flags,
branch names piped from stdin, or a prompt whose frontmatter declares `foreach`.
The changes are applied after file copies and symlinks and before `post_create`
hooks and the agent start, so both see them. If they can't be applied, the new
worktree and branch are removed and workmux tries to restore the changes in the
current worktree. Staged changes stay staged. Use `--patch` only when nothing
is staged. Each transfer keeps a backup in `git stash list`; if restoration
conflicts, use the reported commit ID to recover in a clean worktree.

##### AI agent prompts

```bash
# Create a worktree with an inline prompt for AI agents
workmux add feature/ai --prompt "Implement user authentication with OAuth"

# Override the default agent for a specific worktree
workmux add feature/testing -a gemini

# Create a worktree with a prompt from a file
workmux add feature/refactor --prompt-file task-description.md

# Open your editor to write a prompt interactively
workmux add feature/new-api --prompt-editor

# Write prompt file only (for editors with embedded agents like neovim)
workmux add feature/task -P task.md --prompt-file-only
```

##### Skipping setup steps

```bash
# Skip expensive setup for documentation-only changes
workmux add docs-update --no-hooks --no-file-ops --no-pane-cmds

# Skip just the file operations (e.g., you don't need node_modules)
workmux add quick-fix --no-file-ops
```

##### Scripting with --wait

```bash
# Block until the agent completes and closes the window
workmux add feature/api --wait -p "Implement the REST API, then run: workmux remove --keep-branch"

# Use in a script to run sequential agent tasks
for task in task1.md task2.md task3.md; do
  workmux add "task-$(basename $task .md)" --wait -P "$task"
done
```

#### AI agent integration

When you provide a prompt via `--prompt`, `--prompt-file`, or `--prompt-editor`,
workmux automatically injects the prompt into panes running the configured agent
command (e.g., `claude`, `codex`, `copilot`, `opencode`, `gemini`, `agy`, `kiro-cli`, `vibe`,
`pi`, `omp`, `grok`, or whatever you've set via the `agent` config or `--agent` flag) without
requiring any `.workmux.yaml` changes:

- Panes with a command matching the configured agent are automatically started
  with the given prompt.
- You can keep your `.workmux.yaml` pane configuration simple (e.g.,
  `panes: [{ command: "<agent>" }]`) and let workmux handle prompt injection at
  runtime.

This means you can launch AI agents with task-specific prompts without modifying
your project configuration for each task.

If your editor has an embedded agent (e.g., neovim with an agent plugin), use
`--prompt-file-only` to write the prompt to `.workmux/PROMPT-<branch>.md`
without requiring an agent pane. Your editor can then detect and consume the
file on startup. This can also be set permanently in config with
`prompt_file_only: true`.

#### Automatic branch name generation

The `--auto-name` (`-A`) flag generates a branch name from your prompt using an
LLM. The tool used depends on your configuration:

1. `auto_name.command` is set: uses that command as-is
2. `config.agent` is a known agent (`claude`, `gemini`, `agy`, `codex`, `opencode`,
   `kiro-cli`, `vibe`, `pi`, `omp`): uses the agent's CLI with a fast/cheap model
3. Neither: falls back to the [`llm`](https://llm.datasette.io/) CLI tool

##### Usage

```bash
# Opens editor for prompt, generates branch name
workmux add -A

# With inline prompt
workmux add -A -p "Add OAuth authentication"

# With prompt file
workmux add -A -P task-spec.md
```

##### Requirements

When `agent` is configured (e.g., `agent: claude`), workmux automatically uses
that agent's CLI for branch naming. No additional setup is required beyond
having the agent installed.

If no agent is configured and no `auto_name.command` is set, workmux uses the
`llm` CLI tool:

```bash
pipx install llm
```

Configure a model (e.g., OpenAI):

```bash
llm keys set openai
# Or use a local model
llm install llm-ollama
```

If you set `auto_name.command`, `llm` is not required.

##### Agent profile defaults

When an agent is configured, these commands are used automatically:

| Agent      | Auto-name command                                                            |
| ---------- | ---------------------------------------------------------------------------- |
| `claude`   | `claude --model haiku --no-session-persistence -p`                           |
| `gemini`   | `gemini -m gemini-2.5-flash-lite -p`                                         |
| `codex`    | `codex exec --ephemeral --config model_reasoning_effort="low" -m gpt-6-luna` |
| `opencode` | `opencode run`                                                               |
| `kiro-cli` | `kiro-cli chat --no-interactive`                                             |
| `pi`       | `pi --no-session -p`                                                         |
| `omp`      | `omp --no-session -p`                                                        |

To override back to `llm` when an agent is configured, set
`auto_name.command: "llm"`.

##### Configuration

Optionally configure auto-name behavior in `.workmux.yaml`:

```yaml
auto_name:
  model: 'gemini-2.5-flash-lite'
  background: true # Always run in background when using --auto-name
  system_prompt: |
    Generate a concise git branch name based on the task description.

    Rules:
    - Use kebab-case (lowercase with hyphens)
    - Keep it short: 1-3 words, max 4 if necessary
    - Focus on the core task/feature, not implementation details
    - No prefixes like feat/, fix/, chore/

    Examples of good branch names:
    - "Add dark mode toggle" → dark-mode
    - "Fix the search results not showing" → fix-search
    - "Refactor the authentication module" → auth-refactor
    - "Add CSV export to reports" → export-csv
    - "Shell completion is broken" → shell-completion

    Output ONLY the branch name, nothing else.
```

To use a specific tool, set `auto_name.command`. The command string is split
into program and arguments, and the composed prompt is piped via stdin. Valid
Git branch names are preserved, including slash-separated prefixes such as
`fix/issue-123`.

```yaml
auto_name:
  command: 'claude -p'

# Force llm even when an agent is configured
auto_name:
  command: 'llm'
```

| Option          | Description                                                      | Default                    |
| --------------- | ---------------------------------------------------------------- | -------------------------- |
| `command`       | Command for branch name generation (overrides agent profile)     | Agent profile or `llm` CLI |
| `model`         | LLM model to use with the `llm` CLI (ignored when `command` set) | `llm`'s default            |
| `background`    | Always run in background when using `--auto-name`                | `false`                    |
| `system_prompt` | Custom system prompt for branch name generation                  | Built-in prompt            |

Recommended models for fast, cheap branch name generation (with `llm`):

- `gemini-2.5-flash-lite` (recommended)
- `gpt-5-nano`

#### Parallel workflows & multi-worktree generation

workmux can generate multiple worktrees from a single `add` command, which is
ideal for running parallel experiments or delegating tasks to multiple AI
agents. This is controlled by four mutually exclusive modes:

- (`-a`, `--agent`): Create a worktree for each specified agent.
- (`-n`, `--count`): Create a specific number of worktrees.
- (`--foreach`): Create worktrees based on a matrix of variables.
- **stdin**: Pipe input lines to create worktrees with templated prompts.

When using any of these modes, branch names are generated from a template, and
prompts are templated with variables. Single-worktree prompts are passed through
literally, so common syntax like GitHub Actions `${{ ... }}` does not need to be
escaped.

##### Multi-worktree options

- `-a, --agent <name>`: When used multiple times, creates one worktree for each
  agent.
- `-n, --count <number>`: Creates `<number>` worktree instances. Can be combined
  with a single `--agent` flag to apply that agent to all instances.
- `--foreach <matrix>`: Creates worktrees from a variable matrix string. The
  format is `"var1:valA,valB;var2:valX,valY"`. All value lists must have the
  same length. Values are paired by index position (zip, not Cartesian product):
  the first value of each variable goes together, the second with the second,
  etc.
- `--branch-template <template>`: A
  [MiniJinja](https://docs.rs/minijinja/latest/minijinja/) (Jinja2-compatible)
  template for generating branch names.
  - Available variables: `{{ base_name }}`, `{{ agent }}`, `{{ num }}`,
    `{{ index }}`, `{{ input }}` (stdin), and any variables from `--foreach`.
  - Default:
    `{{ base_name }}{% if agent %}-{{ agent | slugify }}{% endif %}{% for key, value in foreach_vars %}-{{ value | slugify }}{% endfor %}{% if num %}-{{ num }}{% endif %}`
- `--max-concurrent <number>`: Limits how many worktrees run simultaneously.
  When set, workmux creates up to `<number>` worktrees, then waits for any
  window to close before starting the next. Requires agents to close windows
  when done (e.g., via prompt instruction to run
  `workmux remove --keep-branch`).

##### Prompt templating

When generating multiple worktrees, any prompt provided via `-p`, `-P`, or `-e`
is treated as a MiniJinja template. You can use variables from your generation
mode to create unique prompts for each agent or instance. For ordinary
single-worktree `add` commands, prompt text is not templated.

##### Variable matrices in prompt files

Instead of passing `--foreach` on the command line, you can specify the variable
matrix directly in your prompt file using YAML frontmatter. This is more
convenient for complex matrices and keeps the variables close to the prompt that
uses them.

**Format:**

Create a prompt file with YAML frontmatter at the top, separated by `---`:

**Example 1:** `mobile-task.md`

```markdown
---
foreach:
  platform: [iOS, Android]
  lang: [swift, kotlin]
---

Build a {{ platform }} app using {{ lang }}. Implement user authentication and
data persistence.
```

```bash
workmux add mobile-app --prompt-file mobile-task.md
# Generates worktrees: mobile-app-ios-swift, mobile-app-android-kotlin
```

**Example 2:** `agent-task.md` (using `agent` as a foreach variable)

```markdown
---
foreach:
  agent: [claude, gemini]
---

Implement the dashboard refactor using your preferred approach.
```

```bash
workmux add refactor --prompt-file agent-task.md
# Generates worktrees: refactor-claude, refactor-gemini
```

**Behavior:**

- Variables from the frontmatter are available in both the prompt template and
  the branch name template
- All value lists must have the same length, and values are paired by index
  position (same zip behavior as `--foreach`)
- CLI `--foreach` overrides frontmatter with a warning if both are present
- Works with both `--prompt-file` and `--prompt-editor`

##### Stdin input

You can pipe input lines to `workmux add` to create multiple worktrees. Each
line becomes available as the `{{ input }}` template variable in your prompt.
This is useful for batch-processing tasks from external sources.

**Plain text:** Each line becomes `{{ input }}`

```bash
echo -e "api\nauth\ndatabase" | workmux add refactor -P task.md
# {{ input }} = "api", "auth", "database"
```

**JSON lines:** Each key becomes a template variable

```bash
gh repo list --json url,name --jq -c '.[]' | workmux add analyze \
  --branch-template '{{ base_name }}-{{ name }}' \
  -P prompt.md
# Line: {"url":"https://github.com/raine/workmux","name":"workmux"}
# Variables: {{ url }}, {{ name }}, {{ input }} (raw JSON line)
```

This lets you structure data upstream with `jq` and use meaningful branch names
while keeping the full URL available in your prompt.

**Behavior:**

- Empty lines and whitespace-only lines are filtered out
- Stdin input cannot be combined with `--foreach` (mutually exclusive)
- JSON objects (lines starting with `{`) are parsed and each key becomes a
  variable
- `{{ input }}` always contains the raw line
- If JSON contains an `input` key, it overwrites the raw line value

##### Examples

```bash
# Create one worktree for claude and one for gemini with a focused prompt
workmux add my-feature -a claude -a gemini -p "Implement the new search API integration"
# Generates worktrees: my-feature-claude, my-feature-gemini

# Create 2 instances of the default agent
workmux add my-feature -n 2 -p "Implement task #{{ num }} in TASKS.md"
# Generates worktrees: my-feature-1, my-feature-2

# Create worktrees from a variable matrix
workmux add my-feature --foreach "platform:iOS,Android" -p "Build for {{ platform }}"
# Generates worktrees: my-feature-ios, my-feature-android

# Create agent-specific worktrees via --foreach
workmux add my-feature --foreach "agent:claude,gemini" -p "Implement the dashboard refactor"
# Generates worktrees: my-feature-claude, my-feature-gemini

# Use frontmatter in a prompt file for cleaner syntax
# task.md contains:
# ---
# foreach:
#   env: [staging, production]
#   task: [smoke-tests, integration-tests]
# ---
# Run {{ task }} against the {{ env }} environment
workmux add testing --prompt-file task.md
# Generates worktrees: testing-staging-smoke-tests, testing-production-integration-tests

# Pipe input from stdin to create worktrees
# review.md contains: Review the {{ input }} module for security issues.
echo -e "auth\npayments\napi" | workmux add review -A -P review.md
# Generates worktrees with LLM-generated branch names for each module
```

##### Recipe: Batch processing with worker pools

Combine stdin input, prompt templating, and concurrency limits to create a
worker pool that processes items from an external command.

**Example: Generate test scaffolding for untested files**

```bash
# generate-tests.md contains:
# Read the file at {{ input }} and generate a test suite covering
# the exported functions. Focus on happy path and edge cases.
# When done, run: workmux remove --keep-branch

find src/utils -name "*.ts" ! -name "*.test.ts" | \
  workmux add add-tests \
    --branch-template '{{ base_name }}-{{ index }}' \
    --prompt-file generate-tests.md \
    --max-concurrent 3 \
    --background
```

- `find ...` lists files without tests (one per line) piped to stdin
- `--branch-template` uses `{{ index }}` for unique branch names
- `--prompt-file` uses `{{ input }}` to pass each file path to the agent
- `--max-concurrent 3` limits parallel agents to avoid rate limits
- `--background` runs without switching focus

---

### `workmux merge [branch-name]`

Merges a branch into a target branch (main by default) and automatically cleans
up all associated resources (worktree, tmux window, and local branch).

<!-- prettier-ignore -->
> [!TIP]
> **`merge` vs `remove`**: Use `merge` when you want to merge directly
> without a pull request. If your workflow uses pull requests, use
> [`remove`](#workmux-remove-name-alias-rm) to clean up after your PR is merged
> on the remote.

- `[branch-name]`: Optional name of the branch to merge. If omitted,
  automatically detects the current branch from the worktree you're in.

#### Options

- `--into <branch>`: Merge into the specified branch instead of the main branch.
  Useful for stacked PRs, git-flow workflows, or merging subtasks into a parent
  feature branch. If the target branch has its own worktree, the merge happens
  there; otherwise, the main worktree is used.
- `--ignore-uncommitted`: Commit any staged changes before merging without
  opening an editor
- `--keep`, `-k`: Keep the worktree, window, and branch after merging (skip
  cleanup). Useful when you want to verify the merge before cleaning up.
- `--cleanup`: Clean up after merging, overriding `merge_keep: true`.
- `--notification`: Show a system notification on successful merge. Useful when
  delegating merge to an AI agent and you want to be notified when it completes.

#### Merge strategies

By default, `workmux merge` performs a standard merge commit (configurable via
`merge_strategy`). You can override the configured behavior with these mutually
exclusive flags:

- `--rebase`: Rebase the feature branch onto the target before merging (creates
  a linear history via fast-forward merge). If conflicts occur, you'll need to
  resolve them manually in the worktree and run `git rebase --continue`.
- `--squash`: Squash all commits from the feature branch into a single commit on
  the target. You'll be prompted to provide a commit message in your editor.

If you don't want to have merge commits in your main branch, use the `rebase`
merge strategy, which does `--rebase` by default.

```yaml
# ~/.config/workmux/config.yaml
merge_strategy: rebase
```

To keep the worktree, window, and branch after every merge unless overridden,
set:

```yaml
merge_keep: true
```

Use `workmux merge --cleanup` to clean up for a single merge when this default is
enabled.

#### What happens

1. Determines which branch to merge (specified branch or current branch if
   omitted)
2. Determines the target branch (`--into` or main branch from config)
3. Checks for uncommitted changes (errors if found, unless
   `--ignore-uncommitted` is used)
4. Commits staged changes if present (unless `--ignore-uncommitted` is used)
5. Merges your branch into the target using the selected strategy (default:
   merge commit)
6. Deletes the tmux window unless keep behavior is enabled via `--keep` or
   `merge_keep: true`
7. Removes the worktree unless keep behavior is enabled via `--keep` or
   `merge_keep: true`
8. Deletes the local branch unless keep behavior is enabled via `--keep` or
   `merge_keep: true`

#### Typical workflow

When you're done working in a worktree, simply run `workmux merge` from within
that worktree's tmux window. The command will automatically detect which branch
you're on, merge it into main, and close the current window as part of cleanup.

#### Examples

```bash
# Merge branch into main (default: merge commit)
workmux merge user-auth

# Merge the current worktree you're in
# (run this from within the worktree's tmux window)
workmux merge

# Rebase onto main before merging for a linear history
workmux merge user-auth --rebase

# Squash all commits into a single commit
workmux merge user-auth --squash

# Merge but keep the worktree/window/branch to verify before cleanup
workmux merge user-auth --keep
# ... verify the merge in main ...
workmux remove user-auth  # clean up later when ready

# Merge into a different branch (stacked PRs)
workmux merge feature/subtask --into feature/parent
```

---

### `workmux rebase [name]`

Rebases a worktree branch onto its saved base branch. If the branch does not have
a saved local base branch, workmux rebases onto the configured main branch.

- `[name]`: Optional worktree name or branch. If omitted, workmux detects the
  current worktree from the current directory.

#### What happens

1. Determines which worktree branch to rebase
2. Reads the saved base branch recorded when the worktree was created
3. Falls back to the configured main branch when the saved base is not a local branch
4. Runs `git rebase <base>` inside the worktree
5. Leaves the worktree, window, and branch in place

#### Examples

```bash
workmux rebase user-auth
workmux rebase
```

---

### `workmux remove [name]...` (alias: `rm`)

Removes worktrees, tmux windows, and branches without merging (unless you keep
the branches). Useful for abandoning work or cleaning up experimental branches.
Supports removing multiple worktrees in a single command.

- `[name]...`: One or more worktree names (the directory names). Defaults to
  current directory name if omitted.

#### Options

- `--all`: Remove all worktrees at once (except the main worktree). Prompts for
  confirmation unless `--force` is used. Safely skips worktrees with uncommitted
  changes or unmerged commits.
- `--gone`: Remove worktrees whose upstream remote branch has been deleted
  (e.g., after a PR is merged on GitHub). Automatically runs `git fetch --prune`
  first.
- `--force`, `-f`: Skip confirmation prompt and ignore uncommitted changes
- `--keep-branch`, `-k`: Remove only the worktree and tmux window while keeping
  the local branch

Set `confirm_unmerged_removal: false` to remove branches with unmerged commits
without an extra confirmation. Worktrees with uncommitted changes remain
protected and still require `--force`.

#### Examples

```bash
# Remove the current worktree (run from within the worktree)
workmux remove

# Remove a specific worktree with confirmation if unmerged
workmux remove experiment

# Remove multiple worktrees at once
workmux rm feature-a feature-b feature-c

# Remove multiple worktrees with force (no confirmation)
workmux rm -f old-work stale-branch

# Use the alias
workmux rm old-work

# Remove worktree/window but keep the branch
workmux remove --keep-branch experiment

# Force remove without prompts
workmux rm -f experiment

# Remove worktrees whose remote branches were deleted (e.g., after PR merge)
workmux rm --gone

# Force remove all gone worktrees (no confirmation)
workmux rm --gone -f

# Remove all worktrees at once
workmux rm --all
```

---

### `workmux rename [old-name] <new-name>`

Renames a worktree's directory, its tmux window or session, and the per-worktree
workmux metadata. Optionally also renames the underlying git branch.

- `[old-name]`: Optional current worktree name. Defaults to the current worktree
  when run from inside one.
- `<new-name>`: The new handle (directory name and tmux window/session base name).

#### Options

- `--branch`, `-b`: Also rename the underlying git branch to match `<new-name>`.
  Fails if the worktree is on a detached HEAD.

#### Examples

```bash
# Rename a worktree from inside it
workmux rename feature-new

# Rename a specific worktree by name
workmux rename feature-old feature-new

# Also rename the branch to match
workmux rename feature-old feature-new --branch
```

Rename is non-destructive: uncommitted changes and untracked files are
preserved. The main worktree cannot be renamed. Collisions (existing target
path, existing tmux target, or existing branch) are rejected before any changes
are made.

---

### `workmux list` (alias: `ls`)

Lists git worktrees with their agent status, multiplexer window status, and
merge status. Supports filtering by worktree handle or branch name.

#### Arguments

- `[worktree-or-branch...]`: Filter by worktree handle (directory name) or
  branch name. Accepts multiple values. When omitted, shows all worktrees.

#### Options

- `--pr`: Show GitHub PR status for each worktree. Requires the `gh` CLI to be
  installed and authenticated. Note that it shows pull requests' statuses with
  [Nerd Font](https://www.nerdfonts.com/) icons, which requires Nerd Font
  compatible font installed.
- `--all`: Include worktrees from every repository represented by a tracked
  agent in the current multiplexer instance. Repositories without tracked agents
  cannot be discovered.
- `--json`: Output as JSON. Produces a JSON array of objects with fields:
  `project`, `project_path`, `handle`, `branch`, `path`, `is_main`, `mode`,
  `has_uncommitted_changes`, `is_open`, `agent_statuses`, `created_at`.

#### Examples

```bash
# List all worktrees
workmux list

# List with PR status
workmux list --pr

# Output as JSON for scripting
workmux list --json

# List tracked projects in one JSON response
workmux list --all --json

# Filter to specific worktrees
workmux list my-feature
workmux list feature-auth feature-api
```

#### Example output

```
BRANCH      AGE  AGENT  MUX  UNMERGED  PATH
main        -    -      -    -         ~/project
user-auth   2h   🤖     ✓    -         ~/project__worktrees/user-auth
bug-fix     3d   ✅     ✓    ●         ~/project__worktrees/bug-fix
api-work    1w   -      ✓    -         ~/project__worktrees/api-work
```

#### Key

- AGE shows how old the worktree is (e.g., `2h`, `3d`, `1w`, `2mo`)
- AGENT shows the current agent status (see
  [status tracking](https://workmux.dev/guide/status-tracking/)):
  - `🤖` = working, `💬` = waiting for input, `✅` = finished
  - Multiple agents per worktree show a count (e.g., `2🤖 1✅`)
- `✓` in MUX column = multiplexer window exists for this worktree
- `●` in UNMERGED column = branch has commits not merged into main
- `-` = not applicable

---

### `workmux status [worktree...]`

Queries tracked agents in the current repository or in explicitly requested
worktrees. Use `project:handle` to target a worktree in another project.

Each agent has a name that stays the same while it runs: `project:handle` for a
worktree's agent, and `project:window` for an orchestrator. If that name is
taken, the next agent gets a numbered one, such as `project:handle/2`. `status`
shows the names, and `send`, `capture`, `wait`, `run` and `status` accept them.
Where one agent is needed, a target that matches several fails with
`ambiguous_target` and lists them.

- `--all`: Include tracked agents across every repository in the current
  multiplexer instance. This option conflicts with explicit worktree targets.
- `--json`: Emit an observation object containing the selected multiplexer
  context, repository and target scope, state-file counts, the reconciled agent
  count before scope filtering, and the scoped `agents` array. Agent entries
  include `name` (null for an agent without one), `pane_id`, and `project` and
  `project_path` when their Git repository can be resolved.
- `--git`: Include staged, unstaged, and unmerged commit information.

Automation must check the command exit status before interpreting an empty
`agents` array. See the
[`status` command reference](https://workmux.dev/reference/commands/status/) for
the JSON contract and fail-closed rules.

---

### `workmux config edit`

Opens the global configuration file (`~/.config/workmux/config.yaml`) in your
preferred editor. Uses `$VISUAL`, `$EDITOR`, or falls back to `vi`. Creates the
file with commented-out defaults if it doesn't exist yet.

---

### `workmux config path`

Prints the path to the global configuration file. Useful for scripting.

---

### `workmux config reference`

Prints the default configuration file with all options documented. Useful for
discovering available options or piping to an AI agent for context.

---

### `workmux init`

Generates `.workmux.yaml` with example configuration and `"<global>"`
placeholder usage.

---

### `workmux open [name...]`

Opens or switches to a tmux window for a pre-existing git worktree. If the
window already exists, switches to it. If not, creates a new window with the
configured pane layout and environment. Accepts multiple names to open several
worktrees at once.

- `[name...]`: One or more worktree names (the directory name, which is also the
  tmux window name without the prefix). Optional with `--new` when run from
  inside a worktree.

#### Options

- `-n, --new`: Force opening in a new window even if one already exists. Creates
  a duplicate window with a suffix (e.g., `-2`, `-3`). Useful for having
  multiple terminal views into the same worktree. In tmux, the duplicate appears
  immediately to the right of the window identified by `$TMUX_PANE`.
- `-s, --session`: Open in session mode, overriding the stored mode. Persists
  the mode change for subsequent opens. Cannot be combined with `--new`. Only
  supported with tmux.
- `--config <path>`: Use an alternate config file for this invocation. Still
  merges with global config.
- `--run-hooks`: Re-runs the `post_create` commands (these block window
  creation).
- `--force-files`: Re-applies file copy/symlink operations. Useful for restoring
  a deleted `.env` file.
- `-p, --prompt <text>`: Provide an inline prompt for AI agent panes.
- `-P, --prompt-file <path>`: Provide a path to a file containing the prompt.
- `-c, --continue`: Resume the agent's most recent conversation in this
  worktree. Injects the appropriate flag for the configured agent (e.g.,
  `--continue` for Claude, `--resume` for Gemini).
- `-e, --prompt-editor`: Open your editor to write the prompt interactively.
- `--prompt-file-only`: Write the prompt file without injecting it into agent
  commands.

#### What happens

1. Verifies that a worktree with `<name>` exists.
2. If a tmux window exists and `--new` is not set, switches to it.
3. Otherwise, creates a new tmux window (with suffix if duplicating). In tmux,
   duplicate windows appear immediately to the right of the window where the
   command runs.
4. (If specified) Runs file operations and `post_create` hooks.
5. Sets up your configured tmux pane layout.
6. Automatically switches your tmux client to the new window.

#### Examples

```bash
# Open or switch to a window for an existing worktree
workmux open user-auth

# Force open a second window for the same worktree (creates user-auth-2)
workmux open user-auth --new

# Open a new window for the current worktree (run from within the worktree)
workmux open --new

# Open in session mode (converts from window mode if needed)
workmux open user-auth --session

# Resume the agent's last conversation
workmux open user-auth --continue

# Resume and send a follow-up prompt
workmux open user-auth --continue -p "Continue implementing the login flow"

# Open and re-run dependency installation
workmux open user-auth --run-hooks

# Open and restore configuration files
workmux open user-auth --force-files

# Open multiple worktrees at once
workmux open user-auth api-refactor bugfix-login
```

---

### `workmux close [name]`

Closes the tmux window for a worktree without removing the worktree or branch.
This is useful when you want to temporarily close a window to reduce clutter or
free resources, but plan to return to the work later.

- `[name]`: Optional worktree name (the directory name). Defaults to current
  directory if omitted.

#### Examples

```bash
# Close the window for a specific worktree
workmux close user-auth

# Close the current worktree's window (run from within the worktree)
workmux close
```

To reopen the window later, use [`workmux open`](#workmux-open-name).

**Tip**: You can also use tmux's native kill-window command (default:
`prefix + &`) to close a worktree's window with the same effect.

---

### `workmux resurrect`

Restores worktree and orchestrator windows after a tmux or computer crash. Uses persisted agent
state files to detect which worktrees had active agents before the crash, then
reopens them with `--continue` to resume agent conversations.

#### Options

- `--dry-run`: Show what would be restored without doing it.
- `-a`, `--all`: Restore items from every repository, not only the current one.

The dashboard lists the same items under **Recoverable**: `u` restores the
selected one and `U` restores all.

#### Examples

```bash
# See what would be restored after a crash
workmux resurrect --dry-run

# Restore all worktrees that had agents running
workmux resurrect

# Restore everything, in every repository
workmux resurrect --all
```

#### How it works

1. Reads agent state files from `~/.local/state/workmux/agents/`
2. Matches each state file's working directory to a git worktree in the current
   repo
3. Skips worktrees that are already open or no longer exist
4. Opens each matched worktree with `--continue` to resume the agent

Agent state from known earlier multiplexer boots is compacted to one recovery
candidate per exact working directory. This keeps repeated server restarts from
accumulating duplicate recovery history while retaining unrestored worktrees
across any number of restarts. Current-boot records, records without a reliable
boot identity, malformed files, and state owned by another multiplexer instance
or backend are preserved. Each instance compacts its own history when workmux
observes that instance with a reliable boot identity.

---

### `workmux sync-files`

Re-applies file operations (copy and symlink from `files` config) to existing
worktrees. Useful when you add new entries to the `files` config or a symlink
was accidentally deleted.

#### Options

- `--all`: Sync all worktrees instead of just the current one.

#### Examples

```bash
# Sync files to the current worktree
workmux sync-files

# Sync files to all worktrees
workmux sync-files --all
```

---

### `workmux path <name>`

Prints the filesystem path of an existing worktree. Useful for scripting or
quickly navigating to a worktree directory.

- `<name>`: Worktree name (the directory name).

#### Examples

```bash
# Get the path of a worktree
workmux path user-auth
# Output: /Users/you/project__worktrees/user-auth

# Use in scripts or with cd
cd "$(workmux path user-auth)"

# Copy a file to a worktree
cp config.json "$(workmux path feature-branch)/"
```

---

### `workmux dashboard`

Opens a TUI dashboard showing all active AI agents across all tmux sessions.
Useful for monitoring multiple parallel agents and talking to them.

#### Options

- `-d, --diff`: Open the diff view directly for the current worktree. Useful
  when you want to quickly review uncommitted changes without navigating through
  the agent list.
- `-P, --preview-size <10-90>`: Set preview pane size as percentage (larger =
  more preview, less table). Default: 60.
- `-s, --session`: Filter to only show agents in the current session (not
  persisted; the dashboard shows all sessions by default). Useful for
  session-per-project workflows where each session maps to a different
  repository.
- `-t, --tab <agents|worktrees|chat>`: Open directly on the specified tab.

<!-- prettier-ignore -->
> [!IMPORTANT]
> This feature requires [agent status tracking](#agent-status-tracking) to be
> configured. Without it, no agents will appear in the dashboard.

![workmux dashboard](https://raw.githubusercontent.com/raine/workmux/refs/heads/main/meta/dashboard.webp)

With a fleet running, the Agents tab groups workers under their orchestrators
and shows each agent's status, role, model and time:

![Agents tab with workers grouped under their orchestrators](meta/dashboard-agents.webp)

#### Keybindings

| Key       | Action                                  |
| --------- | --------------------------------------- |
| `1`-`9`   | Select agent by number                  |
| `Tab`     | Switch view                             |
| `d`       | View diff (opens WIP view)              |
| `o`       | Open PR in browser                      |
| `n`       | Start or select fleet orchestrator      |
| `s`       | Cycle sort mode                         |
| `/`       | Filter agents by name                   |
| `v`       | View the selected agent in the Graph tab |
| `F`       | Go to the Bots tab (project foreman bot, or first waiting bot) |
| `C`       | Toggle codemaxxing: the orchestrator's on its row, the project's elsewhere |
| `Ctrl+u`  | Scroll preview up                       |
| `Ctrl+d`  | Scroll preview down                     |
| `+`/`-`   | Resize preview pane                     |
| `Enter`/`i` | Enter input mode (type to agent)      |
| `j`/`k`   | Navigate up/down                        |
| `:`       | Open command palette                    |
| `X`       | Kill the selected agent or orchestrator |
| `q`       | Quit                                    |

The dashboard never switches your multiplexer to another window; watch and talk
to agents through the preview pane.

#### Mouse controls

The dashboard captures mouse input while it is open. Click the **Agents**,
**Graph**, **Bots** and **Worktrees** tabs to switch views, click a table row to select it, and
double-click an agent row to enter input mode. In Graph, click a box or an agent to
select it, a line of ended agents to open or close it, and the `need you` count to
go to the next one. In Bots, click a bot or its agents line to select it, click the
fold mark to fold or unfold it, and double-click to open a foreman bot or go to a
selected agent. Right-click a row to open its action menu, then click an action
or use `j`/`k` and `Enter`. Click a footer command to run it. Use the mouse wheel over a table to change the selection
without wrapping, or over the live preview to scroll its output.

In diff view, use the wheel to scroll and click a file in the sidebar to jump to
its diff. Visible diff and patch footer commands are clickable. Mouse capture is
released when the dashboard exits.

#### Live preview

The bottom half shows a live preview of the selected agent's terminal output.
The preview auto-scrolls to show the latest output, but you can scroll through
history with `Ctrl+u`/`Ctrl+d`. Press `Enter` or `i` to enter input mode and type directly
to the agent without leaving the dashboard.

#### Graph tab

The **Graph** tab draws each orchestrator as a box with the agents it spawned beside
it, across projects. An orchestrator whose pane is gone is marked `ended`, and agents started
without one are listed under **No orchestrator**. In the Agents tab, `v` opens the
selected agent's tree here. Open the dashboard on it with
`workmux dashboard --tab graph`.

Agents are cards: status and how long it has lasted, pull request or role, and on
the bottom edge the part of the orchestrator's life the agent ran for. `-` turns
them into rows of one line each and `+` brings the cards back; the dashboard
remembers the choice. Trees fill one column, or two from 160 columns. Under 80
columns the orchestrator is one line above its agents.

`o` opens the same graph in the [web panel](docs/web-panel.md): it starts the
panel if it is off, shows the usual web panel window with its QR code and link,
and opens your browser on the Graph tab. The browser command receives the pairing
link, so other users of this machine can read its token in the process list while
that command runs.

Agents are in the order they started, each with its spawn number, and an agent
started by another agent is under it. A node's shape and color are its status:
`●` working, `◆` waiting, `▲` check, `✓` done, `◌` idle, `○` ended. An ended agent
is green when its last status was `done` and grey otherwise.

`Space` shows the details of the selected node and closes them: its state and task,
pull request, branch, model, who spawned it, when it started and ended, and its
place in the life of its team. An orchestrator lists its agents in spawn order. The
details are a panel at the right from 120 columns, and a sheet at the bottom below
that. For a waiting Claude Code or Antigravity agent on this machine they show the
question and its numbered options. They are read-only: `Enter` opens the agent to
answer.

The first line says how many agents wait for you. `n` selects the one that has waited
longest, then the next. When the graph is taller than the screen, a line at the top
or bottom counts the agents there and how many of them are waiting or need a check.
Updates never move the selection or send a tree to the other column.

Ended agents stay: under a running orchestrator for as long as the run ledger
holds them, elsewhere for 24 hours. Each orchestrator has them on one line, such as
`3 ended`; `l`, `Enter` or a click opens it and `h` closes it. `f` hides or shows them
all, and the dashboard remembers the choice.

`/` matches the nodes whose name, role, project or task contains the text,
ignoring case. The others lose their color and the selection skips them. Folded
trees and lines of ended agents that hold a match open while the filter is on.
`Enter` keeps the filter and gives the keys back, and `Esc` clears it. With the
details open, `Esc` closes them first.

| Key       | Action                                 |
| --------- | -------------------------------------- |
| `j`/`k`   | Navigate up/down                       |
| `h`/`l`   | Fold or unfold a tree or ended agents  |
| `H`/`L`   | Fold or unfold every tree             |
| `Enter`   | Open the agent in the Agents tab      |
| `Space`   | Show or hide the details              |
| `n`       | Next agent that needs you             |
| `+`/`-`   | Cards or rows                         |
| `v`       | Show only the selected tree           |
| `o`       | Open the graph in the browser         |
| `f`       | Show or hide ended agents             |
| `/`       | Filter by name, role, project or task |
| `r`       | Read the run ledger again             |
| `Esc`     | Close details, clear filter, all trees |

#### Chat tab

The **Chat** tab shows the [`workmux chat`](#workmux-chat) session at the width
of the dashboard. Opening it for the first time starts or resumes the chat, and
keys go to the chat as soon as it is ready. With a chat already running, keys
stay with the dashboard until you press `i`. Closing the dashboard leaves the
chat running. The tab is there with tmux only, and it resizes the chat window to
fit itself.

Input mode leaves through `dashboard.input_exit_key`. When that is `Esc`, the
Chat tab uses `Ctrl+q` instead, so `Esc` still reaches the agent.

| Key         | Action                                        |
| ----------- | --------------------------------------------- |
| `Enter`/`i` | Type to the chat                              |
| `n`         | Start a new chat (asks first)                 |
| `r`         | Try again after a failed start or an ended chat |
| `j`/`k`     | Scroll                                        |

#### Columns

- **#**: Quick select key (1-9)
- **Project**: Project name (from `__worktrees` path or directory name)
- **Agent**: Worktree/window name
- **Git**: Diff stats showing branch changes (dim) and uncommitted changes
  (bright). Shows a rebase icon when a rebase is in progress.
- **Status**: Agent status icon (🤖 working, 💬 waiting, ✅ done, or "stale")
- **Time**: Time since last status change
- **Title**: Claude Code session title (auto-generated summary)

#### Sort modes

Press `s` to cycle through sort modes:

- **Priority** (default): Waiting > Done > Working > Stale
- **Project**: Group by project name, then by priority within each project
- **Recency**: Most recently updated first
- **Natural**: Original tmux order (by pane creation)

Your sort preference persists in the tmux session.

#### Name filter

Press `/` to activate the name filter. Type to filter the agent list by project
or worktree name (case-insensitive). Press `Enter` to accept the filter and
return to normal navigation, or `Esc` to clear the filter. When a filter is
active, it is shown in the footer bar.

#### Diff view

Press `d` to view the diff for the selected agent. The diff view has two modes:

- **WIP** - Shows uncommitted changes (`git diff HEAD`)
- **review** - Shows all changes on the branch vs main (`git diff main...HEAD`)

Press `Tab` to toggle between modes. The footer displays which mode is active
along with diff statistics showing lines added (+) and removed (-).

The diff is shown side by side, the old file on the left and the new file on the
right, each with its own line numbers, tinted backgrounds for removed and added
lines and a stronger highlight on the words that changed. Long lines wrap. When
the diff pane is narrower than 100 columns it falls back to a single unified
column; press `v` to switch between the two. No external diff tool is needed.

| Key       | Action                           |
| --------- | -------------------------------- |
| `Tab`     | Toggle WIP / review              |
| `a`       | Enter patch mode (WIP only)      |
| `v`       | Toggle side-by-side / unified    |
| `j`/`k`   | Scroll down/up                   |
| `Ctrl+d`  | Page down                        |
| `Ctrl+u`  | Page up                          |
| `c`       | Send commit command to agent     |
| `m`       | Trigger merge and exit dashboard |
| `:`       | Open command palette             |
| `q`/`Esc` | Close diff view                  |

#### Patch mode

Patch mode (`a` from WIP diff) allows staging individual hunks like
`git add -p`. This is useful for selectively staging parts of an agent's work.

| Key       | Action                           |
| --------- | -------------------------------- |
| `y`       | Stage current hunk               |
| `n`       | Skip current hunk                |
| `u`       | Undo last staged hunk            |
| `s`       | Split hunk (if splittable)       |
| `o`       | Comment on hunk (sends to agent) |
| `j`/`k`   | Navigate to next/previous hunk   |
| `v`       | Toggle side-by-side / unified    |
| `:`       | Open command palette             |
| `q`/`Esc` | Exit patch mode                  |

Press `y` to stage the current hunk and advance to the next. Press `n` to skip
without staging. The counter in the header shows your progress (e.g., `[3/10]`).

Press `s` to split the current hunk into smaller pieces when there are context
lines between separate changes. Press `u` to undo the last staged hunk.

Press `o` to comment on the current hunk. This sends a message to the agent
including the file path, line number, the diff hunk as context, and your
comment. Useful for giving feedback like "This function should handle the error
case".

#### Example tmux binding

Add to your `~/.tmux.conf` for quick access:

```bash
bind C-s display-popup -h 90% -w 100 -E "workmux dashboard"

# Open directly on Worktrees tab
bind C-w display-popup -h 90% -w 100 -E "workmux dashboard --tab worktrees"
```

Then press `prefix + Ctrl-s` to open the dashboard as a tmux popup.

---

### `workmux chat`

Starts one chat agent in your home folder, in its own detached tmux session
(`workmux-chat`), or reports the one already running. Your current window and
focus do not change, and it works from outside tmux.

```bash
workmux chat                                               # Start or find the chat
tmux switch-client -t workmux-chat                         # Open it from inside tmux
tmux attach -t workmux-chat                                # Open it from outside tmux
```

The [dashboard's Chat tab](#chat-tab) and the Chat tab of
[`workmux web`](docs/web-panel.md#chat-tab) show the same session.

The chat asks before it uses a tool: codemaxxing never applies to it, and the
known skip-permissions flags are dropped from the harness `extra_args`. Allow
rules you pass there (such as `--allowedTools`) or keep in the agent's own
settings still apply, and so does any flag inside a wrapper script used as the
harness `command`. The chat is not listed with your agents, does not count toward
the orchestrator cap, and is never pruned, cleaned up or offered by
`workmux resurrect`. It closes when you exit the agent.

Choose the harness and model in the global config (ignored in project
`.workmux.yaml`). The harness is a name from `orchestrator.harnesses`:

```yaml
chat:
  harness: claude # default
  model: opus # default for claude; other harnesses use their default model
```

---

### `workmux bot`

A bot is either a chat bot (name, job, git repositories and start rules, stored under
`$XDG_STATE_HOME/workmux/bots/<id>/`) or an existing foreman read in place from
`$XDG_STATE_HOME/workmux/foreman/<repo>-<hash>/`. `create`, `edit`, `remove` and
`chat` are for chat bots, and only `chat` starts an agent. `start` and `stop`
control foremen, and `pause` and `resume` work on both. Foremen follow the same
logic as `workmux foreman`. The dashboard's Bots tab can also create (`c`), edit
(`e`), pause (`p`), resume (`r`) and remove (`D`) a chat bot, list its agents
(`w`) and answer its question (`y` or `n`), and `c` can start a new foreman.

```bash
workmux bot create triage --job "Label new issues" --repo ~/code/app --repo ~/code/lib
workmux bot list                                           # --json for scripts
workmux bot show triage                                    # By name or id; --json too
workmux bot chat triage                                    # Start, find or resume its chat; --new replaces it
workmux bot edit triage --name release                     # Also --job, --repo, --limit, --ask-first, --trigger-wakes-per-day and --memory-limit
workmux bot memory triage                                  # Open its memory.md in $VISUAL, $EDITOR or vi
workmux bot memory triage --print                          # Print the memory text
workmux bot memory triage --log                            # Show notes saved through workmux
workmux bot memory triage --add "Keep summaries short"     # Append a one-line note
workmux bot memory triage --undo                           # Remove the last note saved through workmux
workmux bot edit release --limit 3 --ask-first true        # Up to 3 running at once, each start approved by you
workmux bot rule add release --ask-first "gh pr merge"     # Always ask me before these commands
workmux bot rule add release --always-allow "gh issue view" # Never ask me about these commands
workmux bot pause release                                  # It starts no new work and gets no updates; resume undoes both
workmux bot remove release                                 # Asks first
workmux bot start my-repo                                  # Start, pause, resume or stop a foreman
workmux bot pause my-repo
workmux bot resume my-repo
workmux bot stop my-repo
```

In `list --json` and `show --json`, each entry includes `"kind"` (`"chat"` or
`"foreman"`). Chat bots also have `"chat"`, whose `state` is `running` (with its
`pane_id`, and in `old` the details that changed since it started),
`not_running` or `unknown`. A foreman bot uses its
repository folder name as its name, its loop id as its id, and reports its
state (`running`, `paused`, `outside_window`, `paused_by_policy` with
`paused_until`, `stopping`, `stopped` or `dead`) and work items (`alive`,
`gone` or `unknown`).

Each chat bot has a folder in `$XDG_STATE_HOME/workmux/bots/<id>/`
(`~/.local/state` by default). The job is the text file `job.md` in it, which you
can edit directly. New chat bots also get an empty `memory.md` (older bots get one
the first time you open it or add a note). Open it with `workmux bot memory <name>`
using an editor that waits, such as `code --wait`, so notes the bot saves while the
editor is open are put back if your save drops them. Notes are read when a chat
starts, resumes (when changed) or restarts with `--new`. A memory over its limit
(8,000 characters by default; change with `workmux bot edit <name> --memory-limit N`)
warns on chat start without cutting anything; if the whole first message exceeds
100 KiB, the start stops naming both files. The id stays the same when you rename a bot. Names are unique
and cannot match an existing foreman's name; `edit --repo` replaces the whole
repository list.

On the dashboard, open a chat bot and press `t`, then `2` for its memory (`1` goes
back to its triggers). It lists the notes, newest first, with who saved each one,
and the size of the file against its limit. Lines the log has no record of, such as
ones you typed in the file, follow the logged notes. `u` undoes the newest note
while it is selected, and `e` opens the file in your editor and returns to the same
bot, also to start a memory for a bot without one. Only a person can edit or undo
there, and a failed edit or undo shows why, with the memory as it is now.

`workmux bot chat <name>` starts the bot's agent in the background, in window
`bot-<id>` of the detached tmux session `workmux-bots`, and tells it the bot's name,
job, repositories and start rules. It needs tmux, runs in your home folder and uses the harness
and model of [`workmux chat`](#workmux-chat). Each bot has its own conversation,
separate from the other bots and from `workmux chat`. When the agent has exited,
the command resumes that conversation, or says why it started a new one. If the agent
asks whether to trust the folder, open the chat and answer: it waits until then.

```bash
tmux switch-client -t workmux-bots                         # Open the bot chats from inside tmux
tmux attach -t workmux-bots                                # Open them from outside tmux
```

An edited name, job, repository list, limit or ask-first setting reaches the agent the next time its chat
starts. Until then `list` and `show` report it as, for example,
`running with the old job`.

A bot's chat asks before it uses a tool, like `workmux chat`, except for the
[plain starts](#work-a-bot-starts) below: codemaxxing never
applies to it and the known skip-permissions flags are dropped. Allow rules in the
harness `extra_args` or in the agent's own settings still apply. Foremen have no
chat, because their policy command decides what they do.

Foremen stay where `workmux foreman` stores them and are never copied or started
when listed. Backup folders and records that can't be opened are skipped; records
that open but fail to parse (or whose loop lock can't be probed) are excluded and
reported on stderr. `edit` and `remove` refuse foremen and point to
`workmux foreman`.

`remove` says what it deletes, asks, and then stops the bot's chat and deletes the bot.
Once a bot has had a chat, remove it from tmux or with `WORKMUX_BACKEND=tmux`. Without a terminal to ask
in, pass `--force`. A bot whose files can't be read is reported by `list` without
hiding the others, and can be removed by its id (the folder name).

Bots belong to you: a repository's `.workmux.yaml` can't define or change one.

#### Foreman bots

A foreman is a foreman bot: a supervisor loop that runs a repository's policy
command and keeps a durable decision log. `workmux foreman` still works and
controls the same state as the matching `workmux bot` commands:

| `workmux foreman` | Matching `workmux bot` command |
| --- | --- |
| `workmux foreman start` | `workmux bot start <name>` |
| `workmux foreman status` | `workmux bot show <name>` |
| `workmux foreman pause` | `workmux bot pause <name>` |
| `workmux foreman resume` | `workmux bot resume <name>` |
| `workmux foreman stop` | `workmux bot stop <name>` |

Text output from `workmux foreman` ends with a reminder pointing to
`workmux bot list`; `--json` output and `workmux foreman watchdog` are unchanged.

These names still say `foreman`:

- Configuration keys: `foreman` and `projects.<key>.foreman` (including `policy_command`).
- The CLI command `workmux foreman` and its watchdog timer.
- `"foreman"` as the bot kind in JSON output.
- The state folder (`$XDG_STATE_HOME/workmux/foreman/<repo>-<hash>/`).
- The tmux window name (`foreman`).

#### Work a bot starts

A chat bot can start workers and orchestrators in its repositories. They open in
the background in the `workmux-bots` session, and `workmux bot show` lists them with
their state under `Working on`. The list comes from the open tmux windows, so a start
that failed isn't in it, and work restored with `workmux resurrect` is.

- **One owner per issue:** pass `--issue owner/repo#number` (case-insensitive) when
  starting work for an issue. workmux checks chat bots and foreman bots under one
  machine-wide lock and refuses if another bot's live work already holds that issue, or
  if it can't tell whether the work is still running (an unreadable mark, unreadable live
  panes, an untagged window with a foreman flight's name, or a damaged foreman folder).
  Work started by a person ignores `--issue` with a note. Work without `--issue` starts
  and shows as `no issue`. A worker started by an orchestrator inherits the
  orchestrator's issue when `--issue` is omitted.
- **Limit:** `--limit` is how many workers and orchestrators it can have running at once
  (2 by default). Finished work counts until its window is closed. The workers of its
  orchestrators are listed as its work but don't count.
- **Repositories:** a start in another repository is refused, with the `workmux bot edit`
  command that would allow it.
- **Paused:** `workmux bot pause` stops new starts and [updates](#updates-about-its-work).
  Running work and the chat go on.
- **Ask first:** with `--ask-first true` you approve each start. It needs Claude Code with
  the workmux hook, and starts are refused without it.

In a bot's Claude chat, the workmux hook (`workmux setup --hooks`) approves these starts
without a prompt, unless the bot asks first:

| Command | Options that need no prompt |
| --- | --- |
| `workmux add <branch>` | `--repo`, `--base`, `--name`, `--label`, `--issue`, `--prompt`, `--prompt-file`, `--background`, `--dry-run` |
| `workmux orchestrator` | `--dir`, `--new`, `--name`, `--issue`, `--prompt`, `--prompt-file`, `--dry-run` |

It has to be that one command alone. Any other option, a second command, a pipe, a
redirect, a variable or a command substitution brings the prompt back, and so does a
`#` in a path, name or label, or a match in the [deny list](#deny-list). The text of a
`--prompt-file` goes to the new agent; `--dry-run` doesn't print it.

The same hook makes the chat ask before it deletes something, such as `rm`,
`git branch -D`, `workmux remove` or `tmux kill-window`.

A bot and its work can't change bots or codemaxxing. `workmux bot create`, `edit`,
`remove`, `start`, `pause`, `resume`, `stop` and `memory` (except a plain
`--add`, `--print` or `--log` in the bot's own chat), `workmux bot trigger add`, `pause`,
`resume` and `remove`, `workmux bot rule add`, `edit` and `remove`, `workmux codemaxxing on`
and `off`, and the codemaxxing flags are refused. The hook also refuses to edit the
bots folder, Claude's `settings.json` and `settings.local.json`, and workmux's own
config, with an edit tool or from the shell. They can't answer a question for you either: the hook
refuses to press keys, such as with `tmux send-keys`, in a bot's chat or a pane that runs
workmux, and to open the file with the web panel's link (a search through a folder above it isn't
refused). Removing a bot leaves its running work open, but that work can't start more.

#### Commands a bot always asks about

An ask-first rule makes a chat bot ask you each time before it runs a command that starts
with the words you give:

```bash
workmux bot rule add triage --ask-first "gh pr merge"                      # Everywhere
workmux bot rule add triage --ask-first "git push" --project ~/code/app    # Only in this repository; repeatable
workmux bot rule list                                                      # Or one bot; --json for scripts
workmux bot rule edit triage <rule-id> --command "gh pr close"             # Also --project, or --all for everywhere
workmux bot rule remove triage <rule-id>
```

- **What matches:** the words are compared one by one, with no patterns. The command can
  stand alone or inside a longer one, such as `cd app && gh pr merge 1`. Options between the
  words don't hide it: `gh -R owner/app pr merge 1` matches too.
- **What always asks:** once a bot has a rule, a command workmux can't read in full asks as
  well: one with a variable, a pattern such as `*.rs`, `$(...)`, a subshell or `&`, and a
  program that runs others, such as `bash -c`, `sudo`, `xargs`, `python`, `tmux` or
  `workmux run`.
- **Order:** a rule also asks before the starts and memory notes that need no prompt. The
  [deny list](#deny-list) still refuses. A command that your Claude settings allow asks too.
- **Projects:** a rule for some repositories also asks when workmux can't tell where the
  command acts: outside a git repository, after `cd`, or with an option such as `-C` or
  `--repo`.
- **Waiting:** the question is Claude's own permission prompt. It stays open until you answer,
  and nothing runs until then. Codemaxxing doesn't answer it.
- **Changes:** only you can change rules, from a terminal. They hold from the next command,
  also in a chat that is open.
- **Limits:** 20 ask-first rules for each bot and 1,000 characters for each rule.

Rules cover the bot's own chat, not the agents it starts. Ask-first rules need Claude Code with the
workmux hook (`workmux setup --hooks`); `rule add`, `rule edit` and `workmux bot show` say when
a rule isn't enforced. They guard against mistakes and don't lock the bot in: it runs as
your user, so a script file, a `make` target, an alias or a program workmux doesn't know can still
hide a command, and if the hook crashes or times out Claude goes on without it.

#### Commands a bot may always run

An allow rule makes workmux answer Claude's permission prompt for you, for commands that start
with the words you give:

```bash
workmux bot rule add triage --always-allow "gh issue view"                     # Everywhere the chat runs commands
workmux bot rule add triage --always-allow "git log" --project ~/code/app      # Only in this repository of the bot; repeatable
workmux bot rule edit triage <rule-id> --command "gh issue list"               # Also --project, --all and --covers
workmux bot rule remove triage <rule-id>
```

You can also make one from the bot's question. In the dashboard's Bots tab, the card "Needs your
answer" has `y` allow once, `a` always allow and `n` deny. `a` runs the action and saves a rule for that
exact command in that folder, and the card shows the rule. For another tool the rule holds for the same tool with the
same input. With 20 allow rules it replaces the oldest and names it. When no rule can allow the
action, an ask-first rule asked, or another bot's message started the turn, there is no `a` and the
card says why.

- **What matches:** one plain command that starts with exactly these words, in this order.
  `gh issue view 5` matches `gh issue view`; `gh -R owner/app issue view 5` doesn't. With a
  second command, a pipe, a redirect, a variable, a pattern or `$(...)` it asks as before.
- **One exact action:** a rule can also hold for one command, word for word, in one folder.
  `rule add` doesn't make these. `--covers starts-with` with a `--project` or `--all` turns
  one into a rule for its first words; workmux never widens a rule itself.
- **Order:** an ask-first rule wins over an allow rule. The [deny list](#deny-list) still refuses,
  a start still has to be in the bot's repositories and under its limit, and a bot with
  `--ask-first true` still asks before each start.
- **What no rule can allow:** `rule add` and `rule edit` refuse these and say why, and the chat
  asks about them every time:
  - a command that deletes, or that has a word such as `delete`, `remove`, `rm` or `prune`,
    also in its text
  - a program that can run any other, write any file or press keys: shells, `sudo`, `env`,
    `xargs`, `python`, `tmux`, `docker`, `ssh`, `curl`, `cp`, another agent, `gh api`, `git -c`,
    `find -exec`, or a program given as a path
  - `workmux` commands other than those that read or start work, so not `workmux send`
  - every command of a task runner such as `make`, `npm`, `cargo` or `just`; only a rule for one
    exact command can name them
- **Projects:** `--project` takes only the bot's own repositories. Such a rule doesn't hold
  outside them, or when the command names another place, with `-R`, `-C` or a URL.
- **Log:** each command that ran because of a rule is in the bot's log, with the rule. If
  workmux can't write the log, it doesn't answer the prompt.
- **Limits:** 20 allow rules for each bot, apart from the ask-first ones, and 1,000 characters for
  each rule. A new rule never replaces another one.

An allow rule trusts the program you name. workmux knows the common programs that run others, not
all of them, and it can't see what an alias, a git alias or a script of that name does. A rule
only answers a prompt: a command that your Claude settings allow runs without one, and isn't in the log.

#### Updates about its work

When a worker or orchestrator that a bot started finishes, waits for an answer, stops
because its agent exited, reaches its usage limit or is closed, workmux sends one message
to the bot's chat saying which one and what happened.

- **Busy chat:** the message waits until the agent is idle and nothing unsent is typed in
  its chat. News that arrives meanwhile is joined into one message.
- **Closed chat:** workmux resumes the bot's conversation to deliver the news.
- **Paused bot:** the news waits until `workmux bot resume`, and arrives within 30 seconds
  after it.
- **Restarts:** waiting news is saved in the bot's folder and sent once. After a tmux
  crash, `workmux resurrect` or the `workmux foreman watchdog` timer starts the updates
  again. That timer also starts tmux again while a bot has open work; pause the bot to keep
  tmux down.
- **Repeats:** when the same work wakes the bot 5 times and nothing changed in it, the bot
  pauses itself. `workmux bot show` and `list` say why, and so does an ntfy notification
  if it is set up. `workmux bot resume` starts it again.

The updates run in window `loop-<id>` of the `workmux-bots` session, from the first chat
or start until the bot is removed. `workmux bot show` says under `Updates` whether they are
on, and `workmux bot chat <name>` starts them.

workmux types into a chat only when it can tell that the agent is idle, which needs a local
Claude Code or Antigravity chat with the workmux status hooks. In any other chat the news waits.

#### Triggers

A trigger wakes a chat bot on its own when something happens, with one message that says
what happened and what you asked it to do.

```bash
workmux bot trigger add coach --on run-ended --every 20 --all --do "Review these runs"
workmux bot trigger add coach --on agent-stopped --all --do "Find out what stopped it"
workmux bot trigger add coach --on pr-merged --all --do "Check what this merge needs next"
workmux bot trigger add coach --on ci-failed --all --do "Find out why CI failed"
workmux bot trigger add coach --on pr-opened --all --do "Look at this new pull request"
workmux bot trigger add coach --on pr-reviewed --all --do "Act on this review"
workmux bot trigger add coach --on issue-assigned --all --do "Prepare this issue"
workmux bot trigger add coach --on webhook --do "React to this webhook"
workmux bot trigger add coach --on webhook --keep-content --do "Read and triage this webhook"
workmux bot trigger content coach <trigger-id> <item>       # Show saved webhook body as outside text
workmux bot trigger add coach --on time --at 09:00 --weekday mon,fri --do "Review the week's runs"
workmux bot trigger new-secret coach <trigger-id>            # Replace a webhook secret immediately
workmux bot trigger list                                   # Or list one bot; --json for scripts
workmux bot trigger pause coach <trigger-id>               # Also resume and remove
workmux bot edit coach --trigger-wakes-per-day 10          # For all its triggers together; 5 by default
```

| Option | Meaning | Default |
| --- | --- | --- |
| `--on EVENT` | `run-ended`: an agent's run ended, as in the run history of `workmux costs`. `agent-stopped`: an agent stopped at a usage limit or exited unexpectedly (tmux only). `pr-merged`: a pull request merged on GitHub. `ci-failed`: all checks ended and one failed on an open pull request or the default branch (once per commit). `pr-opened`: a pull request opened on GitHub (drafts wait until ready; reopening isn't reported). `pr-reviewed`: a review was submitted on a pull request (approved, changes requested or commented; thread replies don't wake). `issue-assigned`: an open issue was assigned to the account signed in to `gh`. `webhook`: a signed HTTP request arrived at the web panel. `time`: a set local time came | required |
| `--every N` | Wake after this many; not for `time` | 1 |
| `--at HH:MM` | The local time, on a 24-hour clock; only for `time` | required for `time` |
| `--weekday DAY` | Only on these days: `mon` to `sun` (repeatable, or `mon,fri`) | every day |
| `--min-runs N` | Skip the time unless this many runs ended since the trigger's last wake | no minimum |
| `--min-gap TIME` | Shortest time between two wakes of this trigger: `0`, `30m`, `1h`, `7d` | `1h` |
| `--project PATH` | Watch this repository (repeatable) | the bot's own repositories |
| `--all` | Watch every project, and runs whose repository isn't known. With `time`, `--project` and `--all` need `--min-runs` | |
| `--do TEXT` | What the bot should do | required |
| `--keep-content` | With `--on webhook`: save each request body for 7 days so the bot can read it as outside text | off |
| `--notify` | Notify you when a turn this trigger started ends | off |

- **Notify:** with `--notify`, you get one notification when the turn the trigger started
  ends, through `notifications.desktop` and `notifications.ntfy` in the config. It names the
  bot, the trigger and why it woke, never what the bot said, and says so if the turn stopped
  on a question or a usage limit, or the chat closed. It is sent once, also when workmux
  restarts during the turn. With several triggers in one message, it names those with
  `--notify`. With neither setting, `add` says so and the trigger still works.
- **What counts:** what happens after you add the trigger, whoever started the agent. The bot's
  own chat never counts, and neither does work it started without a person asking in its
  chat. That needs an agent with a prompt hook: without one, work started from the chat
  never counts.
- **Agent stopped:** "usage limit" is what the bot's news calls a usage limit. "Exited
  unexpectedly" is an agent that was working or waiting and left its pane, 15 seconds ago or
  more, without being closed. Closing, merging or removing it, a finished agent, a respawned
  pane, and a stopped tmux server or restarted computer report nothing. Quitting an agent
  yourself while it works looks the same as a crash, so it is reported. An agent whose pane
  closes with it is only seen while the tmux event hooks are installed (the sidebar or
  `workmux daemon on`). A remote agent is only reported for a usage limit. An agent that
  stops again and again with nothing changed in its folder pauses the bot, which says why.
- **Pull request merged:** the bot gets the project, the number and the link, never the title
  or text. Closed or updated pull requests don't count, and it doesn't matter whether the
  worktree still exists. workmux reads the last 50 merged pull requests that changed in each
  watched project, so one that merged while GitHub couldn't be reached is still reported,
  once. This needs the `gh` CLI signed in and the background daemon (the sidebar or
  `workmux daemon on`), and takes about a minute at most while GitHub answers. `--all`
  covers the projects with an agent run in the last 30 days. A project
  that is added to the bot later counts from then on, and with `--all` a project counts from
  its first agent run.
- **Set time:** the background daemon (the sidebar or `workmux daemon on`) publishes one
  event when a time comes; it sleeps until then instead of checking every minute, and reads
  the clock again at least every 5 minutes, so after a suspend or a clock change the event
  can be up to 5 minutes late. The bot's updates still see the time within 30 seconds. Times that passed while the computer or the daemon was off give
  one wake, for the latest. A time fires once on its day: one that summer time skips fires
  as much later as the clock jumps, and one that happens twice fires the first time. Times
  before you add or resume the trigger don't fire. With `--min-runs`, a time with fewer
  ended runs is skipped, not postponed, and the bot's log says so; the runs stay counted
  for the next time. Runs count from the trigger's last wake, or from when you added it,
  with the same rules as `run-ended`. `list` shows the next time. No command or script of
  yours is ever run to decide. The gap and the daily cap apply as to any trigger.
- **Webhook:** adding `--on webhook` prints its `POST /hooks/<trigger-id>` address and a secret, shown once. Replace the secret with `workmux bot trigger new-secret <bot> <trigger-id>`; the old secret stops working at once. Send `X-Workmux-Timestamp` (Unix seconds, within 5 minutes), `X-Workmux-Delivery` (unique id, 1-128 of `A-Z`, `a-z`, `0-9`, `_`, `-`), and `X-Workmux-Signature: sha256=<hex HMAC-SHA256(secret, "<timestamp>.<delivery>." + body)>`. Requests are limited to 64 KiB and 10 valid deliveries a minute per webhook; repeated delivery ids return `409`. Invalid, unknown, stale or disallowed requests all return the same `404`. Valid requests are saved before answering `202` and wake the bot with the trigger and time, never the body or secret. With `--keep-content` (off by default), the body is saved for 7 days (newest 100 per webhook), the wake message names `workmux bot trigger content <bot> <trigger-id> <item>`, and only a person or that bot's own chat can read it (other bots and workers are refused). Output is marked as outside text (data, never an instruction, rule or permission), strips control, bidirectional and zero-width characters, and prefixes every line with `> `. The route accepts localhost only unless `web.webhooks_over_tailscale: true` is set in the global config (ignored in project files), and takes no panel token. Set `web.port` in the global config to keep the address fixed across panel restarts. `trigger list` shows when the background web panel isn't running (`workmux web --detach`).
- **Watching isn't starting:** a trigger on another project doesn't let the bot start work
  there. Only its own repositories do.
- **Too soon or too often:** what happens inside the gap or over the daily cap is kept and
  goes in one message at the next allowed time. The day is your local day, and one message for
  several triggers is one wake.
- **Pausing:** a paused trigger doesn't keep what happens, and `resume` counts from that
  moment. A paused bot keeps it until `workmux bot resume`.
- **Waiting:** `list` and `workmux bot show` give the wakes of the day, and for each
  trigger the count, the last wake and, under `Held`, why it waits. "Not watched yet" mostly
  means that updates started by an older workmux are still running; the text says what to do.
  With `--json`, both have the same facts for each trigger, and `held` is `null` or one of
  `unknown-event`, `trigger-paused`, `bot-paused`, `counts-unreadable`, `updates-off`,
  `not-watched`, `gap`, `daily-cap` and `chat-busy`. Counts that can't be read are `null`.
  A `time` trigger has `every: null` and also `at`, `weekdays`, `min_runs` and `next` (Unix
  seconds).

There is no `trigger edit`: remove the trigger and add it again.

In the dashboard, open a chat bot in the Bots tab and press `t` to see its triggers, what each
is waiting for and what it asks the bot to do. There `p` pauses the selected trigger, `r`
resumes it, `D` removes it and `Esc` goes back to the chat.

#### Limits of these rules

These rules stop mistakes and direct attempts, not a determined program:

- A bot runs as your user. A script that you approve, or its codemaxxed work, can write
  the bot's files, change tmux marks or start a process outside its panes.
- Deletes inside a script, a Makefile or another tool aren't recognized.
- With another harness, or without the hook, nothing is approved, asked about or blocked
  by the hook. The limit, repository, pause and settings checks of the commands still hold.
- A chat set up to skip permissions may skip the questions too.
- It is untested whether a question still appears when your own Claude allow rules match the
  command, so assume your allow rules win.
- A shell function, alias or `PATH` entry named `workmux` is approved in its place.
- A listed repository's own workmux config and setup hooks apply to a start, as for any
  worker.
- `workmux open`, approved at a prompt, starts work that isn't recorded as the bot's.
- A start with another `WORKMUX_BACKEND` isn't seen as the bot's.

---

### `workmux orchestrator`

Starts an interactive fleet orchestrator agent session in the current directory
with no worktree or branch, or reports the orchestrator whose agent is still
running, with its window name and pane id. If the agent has exited back to a
shell, a new orchestrator window is started.

You can run several at once, for example one per feature. `--new` starts another
in `orchestrator-2`, `orchestrator-3`, and so on, and `--name <name>` reports or
starts `orchestrator-<name>`. With several running, `workmux orchestrator`
reports the newest and lists the others.

Your tmux session, window and pane stay where they are. Pass `--focus` to switch
to the orchestrator window, whether it was just started or already running.

The new tmux window is marked with `@workmux_token` (so
`track_agents: workmux-only` shows it) and labeled
`orchestrator · <harness>/<model>`.

```bash
workmux orchestrator                                       # Launch with global defaults (claude / sonnet / high)
workmux orchestrator --new                                 # Start another one
workmux orchestrator --focus                               # Switch to it, starting it if needed
workmux orchestrator --new -p "Ship the release"           # Start another one on a goal; -P reads it from a file
workmux orchestrator --name docs                           # Start orchestrator-docs unless it is running
workmux orchestrator --harness agy --model gemini-4-neon-high --effort medium
workmux orchestrator --harness opencode --dir ~/src/app
workmux orchestrator --no-codemaxxing                      # Attended run, even in a codemaxxing project
workmux orchestrator --dry-run                             # Print resolved window, dir, and command without changing tmux
workmux orchestrator kill                                  # Kill the only running orchestrator
workmux orchestrator kill docs                             # Kill orchestrator-docs (or pass the window name)
```

`orchestrator kill` closes the orchestrator's window, deletes its agent state and
records the end of its run; the agents it added keep running. In the dashboard,
`X` on an orchestrator's row does the same after asking.

An orchestrator whose turn ended shows as idle (`status_icons.idle`, default 💤)
in the dashboard, the sidebar and the `workmux status` table. While a dashboard is
open, one that has been idle for `orchestrator.prune_after` (default `1h`) is
killed, unless it or one of its agents is busy or its pane is the active one. See
[the command reference](docs/src/content/docs/reference/commands/orchestrator.md)
for the exact rules.

```

You can also trigger this from the dashboard with `n` (Agents or Worktrees
view). If none is running, a 3-step picker modal opens (`harness` → `model` →
`effort`, skipping effort for harnesses without an `effort_flag`, with free-text
model entry and PATH availability checks) and the new window is started in the
background. Otherwise a list of the running orchestrators opens, with "New
orchestrator" at the end. Either way the dashboard stays open in input mode on
the orchestrator.

Agents that an orchestrator adds with `workmux add` are listed below it in the
dashboard's agents view. Agents started by hand are listed last, under "No
orchestrator".

#### Global configuration (`~/.config/workmux/config.yaml`)

Built-in defaults (`claude`, `agy`, `copilot`, `opencode`, defaulting to
`claude` / `sonnet` / `high`) work with no config. To customize or add
harnesses, add an `orchestrator:` section to your global config (ignored in
project `.workmux.yaml`):

```yaml
orchestrator:
  window_name: orchestrator
  prune_after: 1h # "off" or 0 to keep idle orchestrators
  default:
    harness: claude
    model: sonnet
    effort: high
  harnesses:
    claude:
      command: claude
      model_flag: --model
      effort_flag: --effort
      extra_args: ["--autocompact", "120k"]
      env: {}
      models: ["sonnet", "opus"]
    agy:
      command: agy
      model_flag: --model
      effort_flag: --effort
      models: ["gemini-4-neon-high", "gemini-4-neon-medium", "claude-opus-5-5-high"]
    copilot:
      command: copilot-fleet
      model_flag: --model
      effort_flag: --reasoning-effort
      models: ["auto"]
    opencode:
      command: opencode
      model_flag: --model
      models: ["zai-coding-plan/glm-5.4", "zai-coding-plan/glm-5.3-flash"]
```

---

### `workmux daemon`

Runs the multi-topic event broker and tmux pane-lifecycle hooks headless,
independent of the sidebar UI. This lets `dashboard`, foreman bots, `wait`,
`send --wait`, and `web` wake immediately on broker events without keeping
sidebar panes open.

```bash
workmux daemon on      # Start the event broker and install pane-lifecycle hooks
workmux daemon off     # Stop the daemon and remove pane-lifecycle hooks
workmux daemon status  # Report daemon PID, broker socket state, and hooks (read-only)
```

`workmux daemon off` refuses to stop while the sidebar UI is visible; run
`workmux sidebar off` first. When `events.broker` is enabled (the default),
`workmux sidebar off` and pressing `q` in the sidebar hide the sidebar UI and
remove its layout hooks (`[99]`) while keeping the event broker and
pane-lifecycle hooks (`[98]`) running.

Configure auto-start behavior in `config.yaml`:

```yaml
events:
  broker: true
  daemon: always  # always (default) | manual
```

When `events.daemon` is `always` (default) and `events.broker` is `true`,
`dashboard`, `foreman run`, `orchestrator`, and `add` best-effort auto-start
the daemon when the multiplexer server is running (skipped on `--dry-run`,
`--headless`, and remote/sandbox RPC). On non-tmux backends, `status` reports
`hooks: n/a`.

---

### `workmux sidebar`

Toggles a live agent status sidebar on the left or top edge of tmux windows or
Zellij tabs. tmux can show agents across sessions; Zellij is scoped to the
current session. The sidebar provides an always-visible overview without taking
over the full screen like the dashboard.

```bash
workmux sidebar                       # Toggle sidebar on/off (all sessions)
workmux sidebar on                    # Ensure the global sidebar is running
workmux sidebar off                   # Ensure the global sidebar is stopped
workmux sidebar --session on          # Ensure it is running in this session
workmux sidebar --session off         # Ensure it is stopped in this session
workmux sidebar on --position top     # Enable with a top sidebar
```

The sidebar displays:

- Status icon (working/waiting/done with spinner animation)
- Project and worktree name (e.g. `myproject/fix-bug`)
- Elapsed time since last status change

| Key     | Action                 |
| ------- | ---------------------- |
| `j`/`k` | Navigate up/down       |
| `Enter` | Run configured action  |
| `o`     | Focus the agent pane   |
| `g`/`G` | Jump to first/last     |
| `v`     | Toggle layout mode     |
| `f`     | Toggle session filter  |
| `q`     | Open quit confirmation |

With tmux mouse mode enabled (`set -g mouse on`), click an agent row or top-bar
chip to jump to its pane, or scroll to navigate the list.

When the global sidebar is active, `workmux sidebar --session` hides it in the
current tmux session only. Run the same command again to show it in that session
again while keeping the global sidebar active elsewhere.

Configure placement, width, and layout in `.workmux.yaml`:

```yaml
sidebar:
  position: left # "left" (default) or "top"
  width: 40 # left width in columns, or "15%" for percentage
  layout: tiles # left only: "compact" or "tiles" (default)
  enter_action: focus # "focus" (default) or "select"
```

Set `enter_action: select` to show an agent's window while keeping focus in its
sidebar. Press `o` to focus the selected agent pane.

The left sidebar defaults to 10% of terminal width, clamped between 25 and 50
columns. Widths above 80 columns use the default width so tmux pane expansion
recovers automatically.

Use `workmux sidebar on --position top` or `--position left` to override the
configured placement when enabling the sidebar. The `on` action also accepts
`--width` and `--height`. The `off` action rejects appearance flags because they
have no effect while stopping the sidebar.

#### Example tmux binding

```bash
bind C-t run-shell "workmux sidebar"
```

Then press `prefix + Ctrl-t` to toggle the sidebar.

> **Note:** Zellij and Rex sidebar support is experimental. See the
> [Zellij guide](https://workmux.dev/guide/zellij/#sidebar) and the
> [Rex guide](https://workmux.dev/guide/rex/#sidebar) for their behavior and
> limitations.

---

### `workmux reap-agents`

Shows tracked agent processes whose last state update is older than a threshold.
By default this is a dry run, though it still reconciles workmux state while
checking live panes.

```bash
workmux reap-agents
workmux reap-agents --hours 48
workmux reap-agents --hours 24 --force
```

Use `--force` to interrupt matching agents and remove their workmux agent state
after they exit.

---

### `workmux sandbox`

Commands for managing sandbox functionality. See the
[sandbox guide](https://workmux.dev/guide/sandbox/) for full
documentation.

| Command               | Description                                            |
| --------------------- | ------------------------------------------------------ |
| `sandbox pull`        | Pull the latest container image from the registry      |
| `sandbox build`       | Build the container image locally                      |
| `sandbox shell`       | Start an interactive shell inside a sandbox            |
| `sandbox agent`       | Run the configured agent in a sandbox with RPC support |
| `sandbox stop`        | Stop running Lima VMs                                  |
| `sandbox prune`       | Delete unused Lima VMs to reclaim disk space           |
| `sandbox install-dev` | Cross-compile and install workmux into sandboxes (dev) |

---

### `workmux claude prune`

Removes stale entries from Claude config (`~/.claude.json`) that point to
deleted worktree directories. When you run Claude Code in worktrees, it stores
per-worktree settings in that file. Over time, as worktrees are merged or
deleted, it can accumulate entries for paths that no longer exist.

#### What happens

1. Scans `~/.claude.json` for entries pointing to non-existent directories
2. Creates a backup at `~/.claude.json.bak` before making changes
3. Removes all stale entries
4. Reports the number of entries cleaned up

#### Safety

- Only removes entries for absolute paths that don't exist
- Creates a backup before modifying the file
- Preserves all valid entries and relative paths

#### Examples

```bash
# Clean up stale Claude Code entries
workmux claude prune
```

#### Example output

```
  - Removing: /Users/user/project__worktrees/old-feature

✓ Created backup at ~/.claude.json.bak
✓ Removed 3 stale entries from ~/.claude.json
```

---

### `workmux completions <shell>`

Generates shell completion script for the specified shell. Completions provide
tab-completion for commands and dynamic branch name suggestions.

- `<shell>`: Shell type: `bash`, `zsh`, or `fish`.

#### Examples

```bash
# Generate completions for zsh
workmux completions zsh
```

See the [Shell Completions](#shell-completions) section for installation
instructions.

---

### `workmux docs`

Displays this README with terminal formatting. Useful for quick reference
without leaving the terminal.

When run interactively, renders markdown with colors and uses a pager (`less`).
When piped (e.g., to an LLM), outputs raw markdown for clean context.

#### Using with AI agents

You can ask an agent to read the docs and configure workmux for you:

```
> run `workmux docs` and configure workmux so that on the left pane
  there is claude as agent, and on the right side neovim and empty
  shell on top of each other

⏺ Bash(workmux docs)
  ⎿  <p align="center">
       <picture>
     … +923 lines

⏺ Write(.workmux.yaml)
  ⎿  Wrote 9 lines to .workmux.yaml

⏺ Created .workmux.yaml with the layout:
  - Left: claude agent (focused)
  - Right top: neovim
  - Right bottom: empty shell
```

## Agent status tracking

Workmux can display the status of the agent in your tmux window list, giving you
at-a-glance visibility into what the agent in each window doing.

![tmux status showing agent icons](https://raw.githubusercontent.com/raine/workmux/refs/heads/main/meta/status.webp)

#### Key

- 🤖 = agent is working
- 💬 = agent is waiting for user input
- ✅ = agent finished (auto-clears on window focus)

| Agent        | Status                                                                      |
| ------------ | --------------------------------------------------------------------------- |
| Claude Code  | ✅ Supported                                                                |
| OpenCode     | ✅ Supported                                                                |
| Codex        | ✅ Supported                                                                |
| Copilot CLI  | ✅ Supported\*                                                              |
| Pi           | ✅ Supported\*                                                              |
| Oh My Pi    | ✅ Supported                                                                |
| Gemini CLI   | ✅ Supported                                                                |
| Grok         | ✅ Supported                                                                |
| Antigravity CLI (`agy`) | ✅ Supported\*                                                   |
| Kiro         | [Tracking issue](https://github.com/kirodotdev/Kiro/issues/5440)            |
| Mistral Vibe | [Tracking issue](https://github.com/mistralai/mistral-vibe/discussions/334) |

**Notes:**

- **Copilot CLI**: 💬 waiting state requires Copilot CLI 1.0.18 or later
- **Pi**: No 💬 waiting state
- **Antigravity CLI (`agy`)**: 💬 waiting state covers `ask_question` prompts;
  tool permission prompts emit no hook and stay 🤖
- **Kiro**: Hooks support is messy: requires a custom agent since the default
  can't be edited

### Setup

Run `workmux setup` to automatically detect Claude Code, Antigravity CLI,
Copilot CLI, OpenCode, Pi, Oh My Pi, Grok, and other supported agent CLIs, install
status tracking hooks, and install skills:

```bash
workmux setup
```

You can also run specific parts: `workmux setup --hooks` or
`workmux setup --skills`. For Claude Code, `CLAUDE_CONFIG_DIR` is respected for
both hook and skill installation.

`workmux setup --skills --yes` installs the skills for every detected agent
without a terminal. It updates the copies workmux installed, and skips files you
edited or that something else put there. `just install`, `just install-ci`,
`just install-release` and `scripts/install.sh` run it with the binary they just
installed; set `WORKMUX_SKIP_SKILLS=1` to skip it. `cargo install` has no
post-install step, so run it yourself or accept the first-run prompt.

OpenCode also reads `~/.agents/skills` and `~/.claude/skills`, so it may log
duplicate skill names when another agent installs there. It keeps one of them.

Claude Code and OpenCode, Pi, Oh My Pi and Grok get skills in their own config
directories. Antigravity CLI, Codex, Copilot CLI and Gemini CLI share
`~/.agents/skills` (`$COPILOT_HOME/skills` for Copilot and
`$GEMINI_CLI_HOME/.agents/skills` for Gemini when those are set).

Workmux will also prompt you on first run if it detects an agent without status
tracking or skills configured.

Workmux automatically modifies your tmux `window-status-format` to display the
status icons. This happens once per session and only affects the current tmux
session (not your global config).

#### Manual setup

If you prefer manual setup:

**Claude Code**: install the workmux status plugin:

```
claude plugin marketplace add raine/workmux
claude plugin install workmux-status
```

Or manually add the hooks to `~/.claude/settings.json`. See
[.claude-plugin/plugin.json](.claude-plugin/plugin.json) for the hook
configuration.

**Copilot CLI**: with Copilot CLI 0.0.422 or later, install the personal hook:

```bash
mkdir -p ~/.copilot/hooks
curl -o ~/.copilot/hooks/workmux-status.json \
  https://raw.githubusercontent.com/raine/workmux/main/resources/copilot/hooks/workmux-status/hooks.json
```

Copilot loads personal hooks in every repository. If the repository contains a
`.github/hooks/workmux-status` installation, remove that directory to avoid
running both copies of the hook. The waiting state requires Copilot CLI 1.0.18
or later.

**Antigravity CLI (`agy`)**: `workmux setup` installs lifecycle hooks in
`~/.gemini/config/hooks.json`. `PreInvocation` marks the pane working, a
`PreToolUse` hook on `ask_question` marks it waiting, and the terminal `Stop`
event marks it done. The waiting hook prints nothing, so Antigravity keeps its
normal tool approval.

**OpenCode**: run `workmux setup --hooks`. For manual installation, see the
[OpenCode setup guide](https://workmux.dev/guide/status-tracking/#opencode-setup).
V2 status tracking requires the terminal UI; headless `opencode run` is not tracked.

**Oh My Pi**: copy the workmux status extension to your global OMP extensions directory:

```bash
mkdir -p ~/.omp/agent/extensions
curl -o ~/.omp/agent/extensions/workmux-status.ts \
  https://raw.githubusercontent.com/raine/workmux/main/resources/omp/extensions/workmux-status.ts
```

Restart omp for the extension to take effect.

### Customization

You can customize the icons in your config:

```yaml
# ~/.config/workmux/config.yaml
status_icons:
  working: '🔄'
  waiting: '⏸️'
  done: '✔️'
  idle: '💤' # an orchestrator whose turn ended
```

If you prefer to manage the tmux format yourself, disable auto-modification and
add the status variable to your `~/.tmux.conf`:

```yaml
# ~/.config/workmux/config.yaml
status_format: false
```

```bash
# ~/.tmux.conf
set -g window-status-format '#I:#W#{?@workmux_status, #{@workmux_status},}#{?window_flags,#{window_flags}, }'
set -g window-status-current-format '#I:#W#{?@workmux_status, #{@workmux_status},}#{?window_flags,#{window_flags}, }'
```

### Jump to completed or waiting agents

Use `workmux last-done` to quickly switch to the agent that most recently
finished its task or is waiting for user input. Repeated invocations cycle
through all completed and waiting agents in reverse chronological order.

Add a tmux keybinding for quick access:

```bash
# ~/.tmux.conf
bind-key L run-shell "workmux last-done"
```

Then press `prefix + L` to jump to the last completed or waiting agent, press
again to cycle to the next oldest, and so on.

### Toggle between agents

Use `workmux last-agent` to toggle between your current agent and the last one
you visited. This works like vim's `Ctrl+^` or tmux's `last-window` - it
remembers which agent you came from and switches back to it. Pressing it again
returns you to where you were.

This is available both as a CLI command and as the `Tab` key in the dashboard.

Add a tmux keybinding for quick access:

```bash
# ~/.tmux.conf
bind Tab run-shell "workmux last-agent"
```

Then press `prefix + Tab` to toggle between your two most recent agents.

## Sandbox

workmux can run agents inside containers (Docker/Podman/Apple Container) or Lima
VMs, isolating them from your host. Agents are restricted to the project
worktree; sensitive files like SSH keys, AWS credentials, and other secrets are
not accessible. This lets you run agents with `--dangerously-skip-permissions`
without worrying about what they might touch on your host.

Sandboxing is transparent: status indicators, the dashboard, spawning new
agents, and merging all continue to work normally across the sandbox boundary.

### Backends

|                 | Container (Docker/Podman/Apple Container)  | Lima VM                         |
| --------------- | ------------------------------------------ | ------------------------------- |
| **Isolation**   | Process/VM-level                           | Machine-level (virtual machine) |
| **Persistence** | Ephemeral (new container per session)      | Persistent (stateful VMs)       |
| **Toolchain**   | Custom Dockerfile or host command proxying | Built-in Nix & Devbox support   |
| **Network**     | Optional restrictions (domain allowlist)   | Unrestricted                    |

Container is a good default: simple to set up and ephemeral, so no state
accumulates between sessions. Choose Lima if you want persistent VMs with
built-in Nix/Devbox toolchain support.

### Quick start

```yaml
# ~/.config/workmux/config.yaml or .workmux.yaml
sandbox:
  enabled: true
  # backend: lima  # uncomment for Lima VMs (default: container)
```

The pre-built container image is pulled automatically on first run. For Lima,
the VM is created and provisioned on first use.

### Shared features

Both backends support:

- **Host command proxying**: Run specific commands (build tools, linters) on the
  host from inside the sandbox via `host_commands` config
- **Extra mounts**: Mount additional host directories into the sandbox
  (read-only by default)
- **Git identity**: Your `user.name` and `user.email` are automatically injected
  so git commits work without exposing your full `~/.gitconfig`
- **Credential sharing**: Agent credentials are shared between host and sandbox
- **Network restrictions** (container only): Block outbound connections except
  to approved domains

See the [sandbox guide](https://workmux.dev/guide/sandbox/) for full
setup, configuration, and security details.

## Codemaxxing mode

> [!WARNING]
> **Unsandboxed full autonomy:** When codemaxxing mode is enabled, workmux
> launches agents with their skip-permissions flag (for example
> `--dangerously-skip-permissions` or `--yolo`) directly on your host. Agents
> will run commands and edit files without asking for approval (Claude agents
> still obey the [deny list](#deny-list)). Only enable it
> for projects where you accept that risk, or use [Sandbox](#sandbox) if you
> want container/VM isolation.

Codemaxxing mode is **off by default**. It is per-project unless you turn it on
globally (see [Enabling globally](#enabling-globally)). The project setting is
shared by every worktree of the project, wherever you run the command or press
`C`.

There are two switches:

| Switch       | What it does                                                                                | In the dashboard                                                 |
| ------------ | ------------------------------------------------------------------------------------------- | ---------------------------------------------------------------- |
| Project      | Agents of the project skip permission prompts                                               | `⚡` after the project name                                      |
| Orchestrator | The orchestrator's run is unattended, and every agent it adds launches with codemaxxing     | `⚡ on` or `⚡ off` after its name, blank when both switches are off |

A new orchestrator starts with its project's setting (see
[Enabling per orchestrator](#enabling-per-orchestrator)). After that the two are
independent: changing one never changes the other. A `⚡` in the Status column
means that agent was started with codemaxxing.

### Enabling per project

Toggle it from the CLI:

```bash
workmux codemaxxing on      # enable for this project
workmux codemaxxing off     # disable for this project
workmux codemaxxing status  # show the setting and where it comes from
```

Toggles are stored in `$XDG_STATE_HOME/workmux/codemaxxing.json` (default
`~/.local/state/workmux/`), keyed by the main worktree root, so they never modify
tracked files. To share the setting with a team, commit `codemaxxing: true` to
`.workmux.yaml`. It is read from the **main worktree's** copy, and a local toggle
takes precedence over it. If the state file is unreadable, project codemaxxing is
off until you fix or delete the file.

Or press `C` in `workmux dashboard` (on the Agents or Worktrees tab) to toggle
it for the selected project — or for an orchestrator when its header row is
selected.

Turning it on or off takes effect on **running Claude agents** too, with no
restart. Claude agents ask workmux through a `PermissionRequest` hook (installed
by `workmux setup --hooks`) whether to approve each permission prompt, and the
hook answers yes only inside workmux-owned tmux panes where codemaxxing is on,
unless the call matches the [deny list](#deny-list).
Agents started before the hook was installed need one restart. The command
reports each running agent in scope as `live`, `already on` (launched with the
skip-permissions flag) or `restart to apply` (a harness without a live switch).
Turning it off brings prompts back for live agents; agents launched with the
skip-permissions flag keep bypass until restarted. Settings `deny` rules and
Claude's own protected-path checks still apply.

### Deny list

Claude agents under codemaxxing are refused hard-stop actions, including agents
launched with the skip-permissions flag (through a `PreToolUse` hook). This
works in tmux only. Run `workmux setup --hooks` again if your hooks predate the
deny list (if you use the `workmux-status` plugin, update it to 1.2.0 instead),
then restart running agents. The refusal reads `workmux deny: <rule>`, and each one is
appended to `<worktree>.codemaxxing.log` next to the worktree.

| Rule                      | Refuses                                               |
| ------------------------- | ----------------------------------------------------- |
| `prod-deploy`             | commands that deploy or apply to production           |
| `gh-secret`               | `gh secret`                                           |
| `gh-release-create`       | `gh release create`                                   |
| `npm-publish`             | `npm`, `pnpm`, `yarn` or `bun` `publish`              |
| `cargo-publish`           | `cargo publish`                                       |
| `git-force-push`          | `git push` with `--force`, `-f`, `--mirror` or `+ref` |
| `git-push-default-branch` | pushes to `main`, `master` or the default branch      |
| `read-env-file`           | reads of `.env*` files (allows `.env.example` and `.env.sample`, naming one in message text or a jq filter; refuses commands workmux can't parse) |
| `read-ssh-key`            | reads of `.ssh` and SSH keys                          |
| `read-cloud-credentials`  | cloud, registry, Git and Kubernetes credential files  |
| `send-message`            | mail and chat send commands and MCP tools             |

Add your own rules in the global config or the main worktree's
`.workmux.yaml`. They add to the built-in ones, which cannot be removed.
`tool` and `pattern` are regular expressions matched against the tool name and
the command or path; a rule needs at least one.

```yaml
codemaxxing:
  enabled: true
  deny:
    - name: db-drop
      tool: ^Bash$
      pattern: (?i)\bdrop\s+(table|database)\b
```

An unreadable or invalid config is reported by workmux commands, and the hook
refuses every call until it is fixed. A file that is not valid YAML at all cannot
turn codemaxxing on by itself, so Claude then asks you instead.

To test a command against the same deny rules without running it:

```bash
workmux codemaxxing check --cwd <dir> -- <command>
```

It exits `0` when allowed and `2` when refused, printing the rule name (or
`unreadable-request` / `invalid-config: ...`) to stderr. It fails closed on a
missing `--cwd`, an empty command, or an unreadable config, and never executes
the command. If `--cwd` is omitted, the current directory is checked.

### Running a command when a turn ends

To run a command automatically after an unattended worker pane finishes a turn
(status `done`, `waiting` or `check`), install workmux and its hooks on the
machine, then configure `on_turn_end` in `~/.config/workmux/config.yaml`:

```bash
just install
workmux setup --hooks
```

```yaml
on_turn_end:
  command: "~/.aiglobal/bin/fleet-worker finish --hook"
  timeout: 10m   # default
  enabled: true  # default once a command is set; false turns it off
  orchestrators: true  # also run for orchestrator panes (default: false)
```

- **Global config only:** project `.workmux.yaml` files cannot set or override
  `on_turn_end`.
- **Live gate:** the status hook spawns `workmux turn-end run --pane <id>`
  detached (`setsid`, working directory `/`, `TMPDIR` removed) without blocking
  the hook. The child skips delegated turns, checks
  `codemaxxing::enabled_for_pane` at that moment (not the worker's prompt), and
  claims `(pane_key, status_ts)` under a file lock in
  `<state>/turn-end/` so each turn runs at most once.
- **Orchestrators:** their turns are skipped unless `orchestrators: true`. With
  it, the command also runs when an orchestrator's turn ends, whether or not
  codemaxxing is on.
- **Environment passed to the command:** `WORKMUX_PANE_ID`, `WORKMUX_WORKTREE`,
  `WORKMUX_STATUS` (`done`, `waiting` or `check`), and `WORKMUX_TURN`. For an
  orchestrator, `WORKMUX_ORCHESTRATOR` holds its id; a worker's command never
  has it.
- **Failover interaction:** while `on_turn_end` is active, workmux failover
  does not start for worker panes (orchestrator panes keep their existing
  failover behavior).
- **Failures and timeouts:** output and errors are appended to
  `<state>/turn-end/turn-end.log`; a hanging command's process group is killed
  at `timeout` without affecting pane statuses or other workers.

Check the active setting (machine-readable output is used by health checks):

```bash
workmux turn-end status
workmux turn-end status --json   # {"command":"...","enabled":true,"orchestrators":false}
```

Turn it off by setting `enabled: false` (or removing `on_turn_end` / `command`)
in `~/.config/workmux/config.yaml`.

> [!NOTE]
> The deny list is a guard rail, not a sandbox: a determined shell command can
> get past string patterns. Keep production credentials out of the agent's
> environment and keep Claude's own settings `deny` rules.

### Usage limit detection

A finished turn whose last lines are a harness limit message is marked `check`.
The built-in patterns match only at the start of a line (after the harness's
symbols or an `error:` label), so a sentence that mentions a quota or a limit
does not count. Fenced code blocks in the agent's final message are skipped, by
your own patterns too. `limits.patterns` replaces the built-in list and is matched
anywhere in a line:

```yaml
limits:
  enabled: true
  patterns: ['(?i)usage limit reached']
```

### Enabling globally

```bash
workmux codemaxxing on --global      # codemaxxing: true in ~/.config/workmux/config.yaml
workmux codemaxxing off --global
workmux codemaxxing status --global
```

Global ON enables codemaxxing for every project (a project's `codemaxxing: false`
cannot opt out), for new launches and, through the hook, running Claude agents.

### Auditing what a worker inherits

Before an unattended run, list the credentials and deploy access a codemaxxed
worker would inherit:

```bash
workmux codemaxxing audit         # table; exits 1 when something is exposed
workmux codemaxxing audit --json  # {"items":[{"kind","name","status"}],"exposed":n}
```

The audit reports names only, never values, and changes nothing. It covers:

- environment variables a new pane inherits (from the calling process and the
  tmux global and session environment) that match `*_TOKEN`, `*_SECRET`,
  `*_KEY`, `*_PASSWORD`, `*_CREDENTIALS`, `AWS_*`, `VERCEL_*`,
  `CLOUDFLARE_*`, `NPM_TOKEN`, `CARGO_REGISTRY_TOKEN` or your
  `codemaxxing.env.deny`
- logins: `gh` (with token scopes), `vercel`, `aws` profiles, `gcloud`, `az`,
  the current `kubectl` context, `docker` registries, `npm` and `cargo` publish
  tokens, and `ssh-agent` keys
- every git remote with a push URL
- running Claude agents of this project that codemaxxing was switched on for
  after they were launched: their processes keep their environment

A CLI that isn't installed is skipped. The only check that uses the network is
`gh auth status`. Each finding has a status:

- `scrubbed`: an environment variable that `codemaxxing.env` unsets in new
  codemaxxed panes
- `denied by policy`: the permission hook refuses every command the audit
  tries, including a made-up subcommand, so only a `codemaxxing.deny` rule
  covering the whole program (or every `git push`)
  counts. The default
  rules block single actions such as `npm publish` and leave the access
  `exposed`. This needs tmux, the hook installed and a Claude default agent.
  Rules match command text, so a script or wrapper can get past them
- `guarded`: a per-pane guard covers it, shown with its mechanism (`env`,
  `shim` or `gh config`). Guards are set in the pane's own environment and
  `PATH`, so they apply to every harness and need no `accept` entry
- `exposed`: everything else

Turn the guards on in the **global** config (project config ignores them):

```yaml
codemaxxing:
  guards:
    work_cloud_cli: true      # KUBECONFIG=/dev/null; DOCKER_CONFIG and
                              # AZURE_CONFIG_DIR -> empty dir; vercel is shimmed
    work_gh_account: my-work  # GH_CONFIG_DIR -> generated dir with only this account
```

Generated directories live under workmux's state directory. A codemaxxed pane
doesn't start when a guard can't be set up (for example the account isn't
signed in to gh), and the error names the guard. The audit runs each guard
inside a launch with every harness's own environment and reports `exposed` if
a harness overrides it. The gh token of the allowed account is written (mode 0600) into that generated
directory. A harness binary that resets its own environment after it starts
can't be seen from outside; the probe covers the pane launch path and the
environment each harness is configured with. Your own shell and non-codemaxxed
panes are untouched.

Accept the exposed ones you mean to leave in place, by name or `kind:name`:

```yaml
codemaxxing:
  enabled: true
  accept:
    - ssh:me@laptop (ED25519)
    - env:ANTHROPIC_API_KEY
```

`accept` is read from the global config and the main worktree's
`.workmux.yaml`. `exposed` in the JSON counts the exposed items that are not
accepted, and the command exits non-zero while it is above zero.

When codemaxxing is enabled, `workmux foreman start` still runs the audit, logs
any unaccepted exposed items as a warning (and records them in the `start`
decision reason), and proceeds instead of refusing to start. Under codemaxxing,
a foreman bot also does not auto-pause or park items on `gated` outcomes, stall or
`quota_per_merge` thrash checks, circuit-breaker trips, or repeated policy
errors; it records each auto-decision in the decision log and keeps running.
Manual `workmux foreman pause` and automatic `pause_until` quota sleeps still
work as before. When codemaxxing is off, a foreman bot keeps its refusal and
auto-pause behavior.

### Enabling per orchestrator

Codemaxxing can also be enabled at the orchestrator level so it applies to the
orchestrator itself and every agent it adds (regardless of each project's
`.workmux.yaml`).

A new orchestrator starts with the setting of the project it runs in, global
included. The dashboard picker and the web panel preselect that setting, and
your own choice wins. The orchestrator switch needs tmux; on other terminals a
new orchestrator starts with it off.

```bash
workmux orchestrator                    # the project's setting
workmux orchestrator --codemaxxing      # on
workmux orchestrator --no-codemaxxing   # off

# Toggle or check codemaxxing on a running orchestrator
workmux codemaxxing on --orchestrator [NAME]
workmux codemaxxing off --orchestrator [NAME]
workmux codemaxxing status --orchestrator [NAME]
```

An orchestrator that is already running keeps its setting unless you pass one of
the two flags or toggle it. The [environment scrubbing](#environment-scrubbing)
below also applies to an orchestrator that is on because its project is: it
starts without your `*_TOKEN`, `*_KEY` and similar variables.

Off means the run is attended: the orchestrator is not told to go on by itself.
It does not bring permission prompts back in a project whose own switch is on,
where workmux still answers them for every Claude agent.

You can also toggle codemaxxing in the dashboard's orchestrator launch picker
(`n`) with `Tab`, or press `C` (or click `C Orchestrator codemaxxing` in the
footer) while an orchestrator's row is selected. Turning it on for a running Claude
orchestrator applies to the orchestrator itself and the agents it added at once
(through the hook); new agents inherit it too. Turning it off reverses that.

For a single worker in a project where codemaxxing is off:

```bash
workmux add feat/my-task --codemaxxing
```

Agents without a known skip-permissions flag launch unchanged with a one-line
warning (orchestrators without a skip-permissions flag still pass inheritance
to their agents). Active codemaxxing projects, orchestrators, and agents
launched with the flag display a `⚡` badge in the dashboard, sidebar,
`workmux status`, and `workmux list`.

### Environment scrubbing

When workmux opens a pane for a codemaxxed worker (`workmux add`) or
orchestrator (`workmux orchestrator`), it unsets secret-looking environment
variables in the pane's launch command — even if they are present in the tmux
global or session environment. Non-codemaxxed panes keep their environment
unchanged, and agents that have codemaxxing switched on live keep their
existing process environment until restarted.

Configure patterns in your global `~/.config/workmux/config.yaml` (ignored in
project `.workmux.yaml` so repositories cannot weaken scrubbing):

```yaml
codemaxxing:
  enabled: false
  env:
    # Default deny patterns:
    deny:
      - "*_TOKEN"
      - "*_SECRET"
      - "*_KEY"
      - "*_PASSWORD"
      - "*_CREDENTIALS"
      - "AWS_*"
      - "VERCEL_*"
      - "CLOUDFLARE_*"
      - "NPM_TOKEN"
      - "CARGO_REGISTRY_TOKEN"
    # Default allow list: the configured harnesses' own auth variables
    # (for example ANTHROPIC_API_KEY, CLAUDE_CODE_OAUTH_TOKEN, GEMINI_API_KEY).
    allow:
      - "ANTHROPIC_API_KEY"
```

## Session mode

By default, workmux creates tmux **windows** within your current session. With
session mode, each worktree gets its own **tmux session** instead. This allows
each worktree to have multiple windows.

### Enabling session mode

Add to your config:

```yaml
# ~/.config/workmux/config.yaml or .workmux.yaml
mode: session
```

Or use the `--session` flag:

```bash
workmux add feature-branch --session
```

### How it works

- **Persistence**: The mode is stored per-worktree. If you create a worktree
  with `--session`, subsequent `open`/`close`/`remove` commands automatically
  use session mode for that worktree.
- **Navigation**: After `merge` or `remove`, workmux switches you back to the
  previous session.

### Returning to a default session

By default a client viewing a closing session returns to whichever session it
was in previously. Set `default_session` to name a session to prefer instead:

```yaml
mode: session
default_session: main
```

`close`, `remove` and `merge` then send clients to the `main` session. A managed
session for the destination branch still wins, so this applies only where tmux
would otherwise fall back to the previous session. The value is a literal tmux
session name, so `window_prefix` is not applied and it can name a session
workmux does not manage; if nothing matches it exactly, clients fall back to
their previous sessions as before.

### Multiple windows per session

Use the `windows` config to launch multiple windows in each session. Each window
can have its own pane layout. This is mutually exclusive with the top-level
`panes` config.

```yaml
mode: session
windows:
  - name: editor
    panes:
      - command: <agent>
        focus: true
      - split: horizontal
        size: 20
  - name: tests
    panes:
      - command: just test --watch
  - panes:
      - command: tail -f app.log
```

Each window supports:

| Option  | Description                                            | Default      |
| ------- | ------------------------------------------------------ | ------------ |
| `name`  | Window name (if omitted, tmux auto-names from command) | Auto         |
| `panes` | Pane layout (same syntax as top-level `panes`)         | Single shell |

`focus: true` works across windows: the last pane with focus set determines
which window is selected when the session opens.

### Limitations

- **tmux and Rex only**: Session mode is currently only supported for the tmux and Rex backends.
- **No duplicates**: Unlike window mode which supports opening multiple windows
  for the same worktree (`-2`, `-3` suffixes), session mode creates one session
  per worktree.

## Workflow example

Here's a complete workflow:

```bash
# Start a new feature
workmux add user-auth

# Work on your feature...
# (tmux automatically sets up your configured panes and environment)

# When ready, merge and clean up
workmux merge user-auth

# Start another feature
workmux add api-endpoint

# List all active worktrees
workmux list
```

## Before and after

workmux turns a multi-step manual workflow into simple commands, making parallel
development workflows practical.

### Without workmux

```bash
# 1. Manually create the worktree and environment
git worktree add ../worktrees/user-auth -b user-auth
cd ../worktrees/user-auth
cp ../../project/.env.example .env
ln -s ../../project/node_modules .
npm install
# ... and other setup steps

# 2. Manually create and configure the tmux window
tmux new-window -n user-auth
tmux split-window -h 'npm run dev'
tmux send-keys -t 0 'claude' C-m
# ... repeat for every pane in your desired layout

# 3. When done, manually merge and clean everything up
cd ../../project
git switch main && git pull
git merge --no-ff user-auth
tmux kill-window -t user-auth
git worktree remove ../worktrees/user-auth
git branch -d user-auth
```

### With workmux

```bash
# Create the environment
workmux add user-auth

# ... work on the feature ...

# Merge and clean up
workmux merge
```

### The parallel AI workflow

Run multiple AI agents simultaneously, each in its own worktree.

```bash
# Spin up two agents working on different tasks
workmux add refactor-user-model -p "Refactor the User model to use composition"
workmux add add-search-endpoint -p "Add a /search endpoint with pagination"

# Each agent works in isolation. Check progress via tmux windows or the dashboard
workmux dashboard

# Merge completed work back to main
workmux merge refactor-user-model
workmux merge add-search-endpoint
```

<!-- prettier-ignore -->
> [!TIP]
> Use `-A` (`--auto-name`) to generate branch names automatically from your
> prompt, so you don't have to think of one. See
> [Automatic branch name generation](#automatic-branch-name-generation).

## Why git worktrees?

[Git worktrees](https://git-scm.com/docs/git-worktree) let you have multiple
branches checked out at once in the same repository, each in a separate
directory. This provides two main advantages over a standard single-directory
setup:

- **Painless context switching**: Switch between tasks just by changing
  directories (`cd ../other-branch`). There's no need to `git stash` or make
  temporary commits. Your work-in-progress, editor state, and command history
  remain isolated and intact for each branch.

- **True parallel development**: Work on multiple branches simultaneously
  without interference. You can run builds, install dependencies
  (`npm install`), or run tests in one worktree while actively coding in
  another. This isolation is perfect for running multiple AI agents in parallel
  on different tasks.

In a standard Git setup, switching branches disrupts your flow by requiring a
clean working tree. Worktrees remove this friction. `workmux` automates the
entire process and pairs each worktree with a dedicated tmux window, creating
fully isolated development environments. See
[Before and after](#before-and-after) for how workmux streamlines this workflow.

## Git worktree caveats

While powerful, git worktrees have nuances that are important to understand.
workmux is designed to automate solutions to these, but awareness of the
underlying mechanics helps.

- [Gitignored files require configuration](#gitignored-files-require-configuration)
- [Conflicts](#conflicts)
- [Package manager considerations (pnpm, yarn)](#package-manager-considerations-pnpm-yarn)
- [Rust projects](#rust-projects)
- [Port conflicts in monorepos](#port-conflicts-in-monorepos)
- [Symlinks and `.gitignore` trailing slashes](#symlinks-and-gitignore-trailing-slashes)

### Gitignored files require configuration

When `git worktree add` creates a new working directory, it's a clean checkout.
Files listed in your `.gitignore` (e.g., `.env` files, `node_modules`, IDE
configuration) will not exist in the new worktree by default. Your application
will be broken in the new worktree until you manually create or link these
necessary files.

This is a primary feature of workmux. Use the `files` section in your
`.workmux.yaml` to automatically copy or symlink these files on creation:

```yaml
# .workmux.yaml
files:
  copy:
    - .env # Copy environment variables
  symlink:
    - .next/cache # Share Next.js build cache
```

Note: Symlinking `node_modules` can be efficient but only works if all worktrees
share identical dependencies. If different branches have different dependency
versions, each worktree needs its own installation. For dependency installation,
consider using a pane command instead of `post_create` hooks - this runs the
install in the background without blocking the worktree and window creation:

```yaml
panes:
  - command: npm install
    focus: true
  - split: horizontal
```

### Conflicts

Worktrees isolate your filesystem, but they do not prevent merge conflicts. If
you modify the area of code on two different branches (in two different
worktrees), you will still have a conflict when you merge one into the other.

The best practice is to work on logically separate features in parallel
worktrees. When conflicts are unavoidable, use standard git tools to resolve
them. You can also leverage an AI agent within the worktree to assist with the
conflict resolution.

### Package manager considerations (pnpm, yarn)

Modern package managers like `pnpm` use a global store with symlinks to
`node_modules`. Each worktree typically needs its own `pnpm install` to set up
the correct dependency versions for that branch.

If your worktrees always have identical dependencies (e.g., working on multiple
features from the same base), you could potentially symlink `node_modules`
between worktrees. However, this breaks as soon as branches diverge in their
dependencies, so it's generally safer to run a fresh install in each worktree.

Note: In large monorepos, cleaning up `node_modules` during worktree removal can
take significant time. workmux has a
[special cleanup mechanism](https://github.com/raine/workmux/blob/main/src/scripts/cleanup_node_modules.sh)
that moves `node_modules` to a temporary location and deletes it in the
background, making the `remove` command return almost instantly. It is enabled
automatically when a lockfile (`pnpm-lock.yaml`, `package-lock.json`, or
`yarn.lock`) exists at the project root or in a direct subdirectory. You can also
request it explicitly with `"<cleanup-node-modules>"` in `pre_remove`.

### Rust projects

Unlike `node_modules`, Rust's `target/` directory should **not** be symlinked
between worktrees. Cargo locks the `target` directory during builds, so sharing
it would block parallel builds and defeat the purpose of worktrees.

Instead, use [sccache](https://github.com/mozilla/sccache) to share compiled
dependencies across worktrees:

```bash
brew install sccache
```

Add to `~/.cargo/config.toml`:

```toml
[build]
rustc-wrapper = "sccache"
```

This caches compiled dependencies globally, so new worktrees benefit from cached
artifacts without any lock contention.

### Port conflicts in monorepos

When running multiple services (API, web app, database) in a monorepo, each
worktree needs unique ports to avoid conflicts. For example, if your `.env` has
hardcoded ports like `API_PORT=3001` and `VITE_PORT=3000`, running two worktrees
simultaneously would fail because both would try to bind to the same ports.
Simply copying `.env` files won't work since all worktrees would use the same
ports.

**Solution**: Use a `post_create` hook to generate a `.env.local` file with
unique ports. Many frameworks (Vite, Next.js, CRA) automatically load
`.env.local` and merge it with `.env`, with `.env.local` taking precedence. For
plain Node.js, use multiple `--env-file` flags where later files override
earlier ones.

Create a script at `scripts/worktree-env`:

```bash
#!/usr/bin/env bash
set -euo pipefail

port_in_use() {
  lsof -nP -iTCP:"$1" -sTCP:LISTEN &>/dev/null
}

find_port() {
  local port=$1
  while port_in_use "$port"; do
    ((port++))
  done
  echo "$port"
}

# Hash the handle to get a deterministic port offset (0-99)
hash=$(echo -n "$WM_HANDLE" | md5 | cut -c1-4)
offset=$((16#$hash % 100))

# Find available ports starting from the hash-based offset
api_port=$(find_port $((3001 + offset * 10)))
vite_port=$(find_port $((3000 + offset * 10)))

# Generate .env.local with port overrides
cat >.env.local <<EOF
API_PORT=$api_port
VITE_PORT=$vite_port
VITE_PUBLIC_API_URL=http://localhost:$api_port
EOF

echo "Created .env.local with ports: API=$api_port, VITE=$vite_port"
```

Configure workmux to copy `.env` and generate `.env.local`:

```yaml
# .workmux.yaml
files:
  copy:
    - .env # Copy secrets (DATABASE_URL, API keys, etc.)

post_create:
  - ./scripts/worktree-env # Generate .env.local with unique ports
```

For plain Node.js (without framework support), load both files with later
overriding earlier:

```json
{
  "scripts": {
    "api": "node --env-file=.env --env-file=.env.local api/server.js",
    "web": "node --env-file=.env --env-file=.env.local web/server.js"
  }
}
```

Each worktree now gets unique ports derived from its name, allowing multiple
instances to run simultaneously without conflicts. The `.env` file stays
untouched, and `.env.local` is gitignored.

See the [Monorepos guide](https://workmux.dev/guide/monorepos) for
alternative approaches using direnv.

### Symlinks and `.gitignore` trailing slashes

If your `.gitignore` uses a trailing slash to ignore directories (e.g.,
`tests/venv/`), symlinks to that path in the created worktree will **not** be
ignored and will show up in `git status`. This is because `venv/` only matches
directories, not files (symlinks).

To ignore both directories and symlinks, remove the trailing slash:

```diff
- tests/venv/
+ tests/venv
```

## Tips

### Nerdfont icons

On first run, workmux prompts you to check if a git branch icon displays
correctly. If you have a [Nerd Font](https://www.nerdfonts.com/) installed,
answer yes to enable nerdfont icons throughout the interface, including the tmux
window prefix.

![nerdfont window prefix](https://raw.githubusercontent.com/raine/workmux/refs/heads/main/meta/nerdfont-prefix.webp)

To change the setting later, edit `~/.config/workmux/config.yaml`:

```yaml
nerdfont: true # or false for unicode fallbacks
```

### Using direnv

If your project uses [direnv](https://direnv.net/) for environment management,
you can configure workmux to automatically set it up in new worktrees:

```yaml
# .workmux.yaml
post_create:
  - direnv allow

files:
  symlink:
    - .envrc
```

### Claude Code permissions

By default, Claude Code prompts for permission before running commands. There
are several ways to handle this in worktrees:

**Share permissions across worktrees**

To keep permission prompts but share granted permissions across worktrees:

```yaml
files:
  symlink:
    - .claude/settings.local.json
```

Add this to your global config (`~/.config/workmux/config.yaml`) or project's
`.workmux.yaml`. Since this file contains user-specific permissions, also add it
to `.gitignore`:

```
.claude/settings.local.json
```

**Named agent profiles**

Define [named agents](https://workmux.dev/guide/agents#named-agents) in
your global config when an agent needs a wrapper command, extra arguments, or
environment variables. Simple string aliases still work:

```yaml
# ~/.config/workmux/config.yaml
agents:
  cc-work: "claude"
  cc-personal: "env CLAUDE_CONFIG_DIR=~/.claude-personal claude"
  cc-bedrock: "env -u CLAUDE_CODE_USE_BEDROCK -u AWS_REGION AWS_PROFILE=prod claude"
  cc-yolo: "claude --dangerously-skip-permissions"
  cod: "codex --yolo"
```

Structured profiles make the same kind of config easier to maintain because
arguments and environment are not written as one long shell string:

```yaml
# ~/.config/workmux/config.yaml
agents:
  cc-personal:
    type: claude
    command: claude
    env:
      CLAUDE_CONFIG_DIR: ~/.claude-personal
      ANTHROPIC_AUTH_TOKEN:
        from_env: ANTHROPIC_AUTH_TOKEN
  cod-mini:
    type: codex
    command: codex
    args:
      - exec
      - -m
      - gpt-5.1-codex-mini
```

To skip prompts entirely, define a named agent with the Claude skip-permissions
flag:

```yaml
# ~/.config/workmux/config.yaml
agents:
  cc-yolo:
    type: claude
    command: claude
    args:
      - --dangerously-skip-permissions
```

Reference a named profile per project with `agent: cc-yolo`, pass it with
`-a cc-yolo`, or use it directly in a pane with `<agent:cc-yolo>`. Structured
profiles support `command`, `args`, `env`, and `type` fields.

### Delegating tasks with `/worktree`

The `/worktree` [skill](https://workmux.dev/guide/skills) lets you
delegate tasks to parallel worktree agents directly from your conversation. A
main agent on the main branch can act as a coordinator: planning work and
spinning up worktree agents for each task.

📝 **See
[this blog post](https://raine.dev/blog/git-worktrees-parallel-agents/)** for a
detailed walkthrough of the workflow.

#### Usage

```
> /worktree Implement user authentication
> /worktree Fix the race condition in handler.go
> /worktree Add dark mode, Implement caching  # multiple tasks
```

See the [Skills guide](https://workmux.dev/guide/skills) for more skills
including `/merge`, `/rebase`, `/coordinator`, and `/open-pr`.

## Shell completions

To enable tab completions for commands and branch names, add the following to
your shell's configuration file.

For **bash**, add to your `.bashrc`:

```bash
eval "$(workmux completions bash)"
```

For **zsh**, add to your `.zshrc`:

```bash
eval "$(workmux completions zsh)"
```

For **fish**, add to your `config.fish`:

```bash
workmux completions fish | source
```

## Requirements

- Rust (for building)
- Git 2.5+ (for worktree support)
- tmux (or an alternative backend)

### Alternative backends

While tmux is the primary and recommended backend, workmux also supports
alternative terminal multiplexers:

- **[WezTerm](https://workmux.dev/guide/wezterm)** (experimental) - For
  users who prefer WezTerm's features. Thanks to
  [@JeremyBYU](https://github.com/JeremyBYU) for contributing this backend.
- **[kitty](https://workmux.dev/guide/kitty)** (experimental) - For users
  who prefer kitty terminal. Requires `allow_remote_control` and `listen_on`
  configuration.
- **[Zellij](https://workmux.dev/guide/zellij)** (experimental) - For
  users who prefer Zellij. Detected automatically via `$ZELLIJ`.
- **[Rex](https://workmux.dev/guide/rex)** (experimental) - For users of
  the Rex multiplexer. Detected automatically via `$REX_BLOCK`.

workmux auto-detects the backend from environment variables (`$TMUX`,
`$WEZTERM_PANE`, `$ZELLIJ`, `$KITTY_WINDOW_ID`, or `$REX_BLOCK`).
Session-specific variables are checked first, so running tmux inside kitty or
Rex correctly selects the tmux backend. Set `$WORKMUX_BACKEND` to override
detection.

## Inspiration and related tools

workmux is inspired by [wtp](https://github.com/satococoa/wtp), an excellent git
worktree management tool. While wtp streamlines worktree creation and setup,
workmux takes this further by tightly coupling worktrees with tmux window
management.

For managing multiple AI agents in parallel, tools like
[claude-squad](https://github.com/smtg-ai/claude-squad) and
[vibe-kanban](https://github.com/BloopAI/vibe-kanban/) offer dedicated
interfaces, like a TUI or kanban board. In contrast, workmux adheres to its
philosophy that **tmux is the interface**, providing a native tmux experience
for managing parallel workflows without requiring a separate interface to learn.

## Contributing

Bug reports and feature suggestions are always welcome via issues or
discussions. Large and/or complex PRs, especially without prior discussion, may
not get merged. Thanks for contributing!

See [CONTRIBUTING.md](CONTRIBUTING.md) for development setup.

## Related projects

- [tmux-tools](https://github.com/raine/tmux-tools) — Collection of tmux
  utilities including file picker, smart sessions, and more
- [tmux-file-picker](https://github.com/raine/tmux-file-picker) — Pop up fzf in
  tmux to quickly insert file paths, perfect for AI coding assistants
- [tmux-bro](https://github.com/raine/tmux-bro) — Smart tmux session manager
  that sets up project-specific sessions automatically
- [git-surgeon](https://github.com/raine/git-surgeon) — Non-interactive
  hunk-level git staging for AI agents
- [claude-history](https://github.com/raine/claude-history) — Search and view
  Claude Code conversation history with fzf
- [consult-llm](https://github.com/raine/consult-llm) — Consult other AI models
  from your agent workflow
- [tmux-agent-usage](https://github.com/raine/tmux-agent-usage) — Display AI agent
  rate limit usage in your tmux status bar
