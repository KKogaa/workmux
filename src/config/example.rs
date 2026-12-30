pub const EXAMPLE_PROJECT_CONFIG: &str = r#"# workmux project configuration
# For global settings, edit ~/.config/workmux/config.yaml
# All options below are commented out - uncomment to override defaults.

#-------------------------------------------------------------------------------
# Appearance
#-------------------------------------------------------------------------------

# Color scheme for the dashboard. Press T (shift+t) in the dashboard to cycle.
# Options: default, emberforge, glacier-signal, obsidian-pop, slate-garden,
#          phosphor-arcade, lasergrid, mossfire, night-sorbet, graphite-code,
#          festival-circuit, teal-drift
# theme: default
#
# Or with explicit dark/light mode (otherwise auto-detected from terminal):
# theme:
#   scheme: emberforge
#   mode: dark

#-------------------------------------------------------------------------------
# Git
#-------------------------------------------------------------------------------

# The primary branch to merge into.
# Default: Auto-detected from remote HEAD, falls back to main/master.
# main_branch: main

# Default base branch/commit to branch from when creating new worktrees.
# Use "auto" to branch from main_branch or the locally detected main/master branch.
# The --base CLI flag always overrides this.
# Default: The currently checked out branch.
# base_branch: auto

# Default merge strategy for `workmux merge`.
# Options: merge (default), rebase, squash
# CLI flags (--rebase, --squash) always override this.
# merge_strategy: rebase

# Keep the worktree, window, and branch after `workmux merge` by default.
# Keep and cleanup CLI flags always override this.
# merge_keep: true

# Confirm before deleting a branch with commits not merged into its base.
# Set to false to remove unmerged branches while still protecting uncommitted changes.
# Default: true.
# confirm_unmerged_removal: false

#-------------------------------------------------------------------------------
# Naming & Paths
#-------------------------------------------------------------------------------

# Directory where worktrees are created.
# Can be relative to repo root or absolute. Supports `~` for home directory
# and `{project}` for the project name, e.g. `~/.workmux/{project}`.
# Regular checkouts use the main directory name. Bare repositories use the
# parent name for dot-prefixed directories, otherwise strip one trailing `.git`.
# Relative paths use Git's main worktree anchor: the bare directory itself,
# except a bare `.git` directory uses its parent. Naming does not change this base.
# Default: Sibling directory '<project>__worktrees'.
# worktree_dir: .worktrees

# Strategy for deriving names from branch names.
# Options: full (default), basename (part after last '/').
# worktree_naming: basename

# Prefix added to worktree directories and tmux window names.
# worktree_prefix: ""

# Prefix for tmux window and session names. Supports the same `{project}` name
# as worktree_dir, e.g. `{project} ` to scope session names by repo.
# Default: "wm-"
# window_prefix: "wm-"

#-------------------------------------------------------------------------------
# Tmux
#-------------------------------------------------------------------------------

# Mode for tmux operations: window (default) or session.
# - window: Create windows within the current tmux session
# - session: Create tmux sessions for each worktree
# mode: session

# Session mode only. Session to return to when a workmux session is closed or
# removed, instead of whichever session the client was in previously.
# Not prefixed with window_prefix. Default: the client's previous session.
# default_session: main

# Window mode only. Tmux session that new worktree windows go into, created if
# missing. `--parent-session` overrides it; session mode ignores it.
# parent_session: agents

# Placement for new tmux windows in window mode.
# Options: after_current (default), rightmost
# window_placement: rightmost

# Custom tmux pane layout (mutually exclusive with 'windows').
# Default: Two-pane layout with shell and clear command.
# panes:
#   - command: pnpm install
#     name: deps
#     focus: true
#   - split: horizontal
#   - command: clear
#     split: vertical
#     size: 5
#   - command: just test --watch
#     split: stacked  # Zellij only

# Multiple windows per session (session mode only, mutually exclusive with 'panes').
# Each window can have its own pane layout. Unnamed windows get tmux's
# automatic naming based on the running command.
# windows:
#   - name: editor
#     panes:
#       - command: <agent>
#         focus: true
#       - split: horizontal
#         size: 20
#   - name: tests
#     panes:
#       - command: just test --watch
#   - panes:
#       - command: tail -f app.log

# Auto-apply agent status icons to tmux window format.
# Default: true
# status_format: true

# Which agents workmux tracks. "all" (default) tracks every agent session;
# "workmux-only" tracks only agents in windows workmux created (tmux only).
# track_agents: all

# Custom icons for agent status display.
# status_icons:
#   working: "🤖"
#   waiting: "💬"
#   done: "✅"
#   check: "⚠"
#   idle: "💤"      # an orchestrator whose turn ended

# Fleet orchestrator (global only). An open dashboard prunes an orchestrator that
# stays idle this long (seconds or 90m, 5h, 1d); "off" or 0 disables it.
# orchestrator:
#   prune_after: 1h

# Chat session started by `workmux chat` (global only). The harness is a name
# from orchestrator.harnesses. Default: claude with opus
# chat:
#   harness: claude
#   model: opus

# Desktop notifications when an agent needs input or finishes (global only).
# The agent must stay in the state for delay_seconds first. Default delay: 1
# notifications:
#   desktop: [waiting, done]
#   delay_seconds: 1
#   ntfy:
#     url: https://ntfy.sh/your-private-topic

#-------------------------------------------------------------------------------
# Agent & AI
#-------------------------------------------------------------------------------

# Agent command for '<agent>' placeholder in pane commands.
# Default: "claude"
# agent: claude

# LLM-based branch name generation (`workmux add -A`).
# auto_name:
#   model: "gpt-4o-mini"
#   system_prompt: "Generate a kebab-case git branch name."
#   background: true  # Always run in background when using --auto-name

#-------------------------------------------------------------------------------
# Hooks
#-------------------------------------------------------------------------------

# Executable and arguments used to run lifecycle hooks. The hook command is
# appended as the final argument. Configure machine-specific paths globally;
# project configuration may override the complete argv.
# Default: ["bash", "-c"]
# hook_shell: ["/opt/homebrew/bin/bash", "-c"]

# Commands to run in new worktree before tmux window opens.
# These block window creation - use for short tasks only.
# Use "<global>" to inherit from global config.
# Set to empty list to disable: `post_create: []`
# post_create:
#   - "<global>"
#   - mise use

# Commands to run before merging (e.g., linting, tests).
# Aborts the merge if any command fails.
# Use "<global>" to inherit from global config.
# Environment variables available:
#   - WM_BRANCH_NAME: The name of the branch being merged
#   - WM_TARGET_BRANCH: The name of the target branch (e.g., main)
#   - WM_WORKTREE_PATH: Absolute path to the worktree
#   - WM_PROJECT_ROOT: Absolute path of the main project directory
#   - WM_HANDLE: The worktree handle/window name
# pre_merge:
#   - "<global>"
#   - cargo test
#   - cargo clippy -- -D warnings

# Commands to run before worktree removal (during merge or remove).
# Useful for backing up gitignored files before cleanup.
# Default: Auto-detects Node.js projects and fast-deletes node_modules.
# Detection looks for a lockfile at the project root or in a direct subdirectory.
# Defining any command here replaces that default; use "<cleanup-node-modules>"
# to keep the fast cleanup alongside your own commands.
# Use "<global>" to inherit from global config.
# Set to empty list to disable: `pre_remove: []`
# Environment variables available:
#   - WM_HANDLE: The worktree handle (directory name)
#   - WM_WORKTREE_PATH: Absolute path of the worktree being deleted
#   - WM_PROJECT_ROOT: Absolute path of the main project directory
# pre_remove:
#   - "<global>"
#   - mkdir -p "$WM_PROJECT_ROOT/artifacts/$WM_HANDLE"
#   - cp -r test-results/ "$WM_PROJECT_ROOT/artifacts/$WM_HANDLE/"
#   - "<cleanup-node-modules>"

#-------------------------------------------------------------------------------
# Files
#-------------------------------------------------------------------------------

# File operations when creating a local worktree.
# files:
#   # Files to copy (useful for .env files that need to be unique).
#   copy:
#     - .env.local
#
#   # Files/directories to symlink (saves disk space, shares caches).
#   # Default: None.
#   # Use "<global>" to inherit from global config.
#   symlink:
#     - "<global>"
#     - node_modules

# Supplemental uploads for remote workspaces. No files are sent by default.
# Uses the same glob and "<global>" conventions as files, independently.
# remote_files:
#   copy:
#     - CLAUDE.local.md
#   # Sources are seeded once and shared remotely, not synchronized.
#   symlink:
#     - shared-data

#-------------------------------------------------------------------------------
# Dashboard
#-------------------------------------------------------------------------------

# Inactivity period before agents count as stale in the dashboard and sidebar.
# Defaults to one hour. Accepts integer seconds or a duration such as 90m or 5h.
# stale_after: 5h

# Actions for dashboard keybindings (c = commit, m = merge).
# Values are sent to the agent's pane. Use ! prefix for shell commands.
# Preview size (10-90): larger = more preview, less table. Use +/- keys to adjust.
# Columns of the agents table, in display order. Omit a column to hide it:
# number, project, worktree, git, pr, status, time, title.
# Worktree columns: number, project, worktree, git, pr, mux, age, agent.
# Default sort mode for the agent list: priority (default), project, recency, natural.
# Used only when no sort preference has been persisted in the dashboard.
# dashboard:
#   commit: "Commit staged changes with a descriptive message"
#   merge: "!workmux merge"
#   layout: stacked # or side_by_side (preview left, table right)
#   preview_size: 60
#   agent_columns: [number, project, worktree, git, pr, status, time, title]
#   worktree_columns: [number, project, worktree, git, pr, mux, age, agent]
#   sort_mode: priority
#   input_exit_key: Esc # Esc or Ctrl+<letter> (a-z)
#   worktrees_tab: true # false hides the Worktrees tab
#   resurrect_interval: 5 # seconds between checks for recoverable agents (minimum 1)
#   usage_command: my-quota-report # text shown in the Usage tab; unset draws toktop's quotas if installed, "" hides the tab
#   usage_interval: 60 # seconds between runs (minimum 5)
#   usage_timeout: 10 # seconds before a run is killed (default 60 for the built-in toktop view)
#   usage_block_at_pct: 80 # used % at which the built-in view marks a pool as blocked

#-------------------------------------------------------------------------------
# Approval detection
#-------------------------------------------------------------------------------

# A turn that ends on a question shows as waiting instead of done, and the
# dashboard `a` key can approve it. Lines matching these regexes count too.
# approval:
#   patterns:
#     - '^⏸ Approval needed:'
#   approve_text: "approved, go ahead"
#   merge_text: "merge the PR and delete the branch"

#   enabled: true
#   patterns:
#     - '(?i)usage limit reached for'
#     - '(?i)rate limit reached for requests?'

#-------------------------------------------------------------------------------
# Failover on a usage limit
#-------------------------------------------------------------------------------

# A pane whose turn ends on a usage-limit match moves to another harness: workmux
# asks route_command (JSON on stdin and stdout) for harness, model and effort,
# starts the replacement from the old branch with its changes and a handoff prompt,
# and leaves the old worker alone, marked handed-off. Global config only.
# failover:
#   enabled: true            # default: codemaxxing agents only
#   route_command: fleet-route failover
#   route_timeout: 60s
#   max_failovers: 2         # per item; then one ntfy push and a human takes over
#   transcript_messages: 12  # bounded transcript summary in the handoff prompt
#   transcript_chars: 4000
#   pane_tail_lines: 40      # last report from the pane when there is no transcript
#   reason_chars: 500        # usage-limit message passed to the route command
#   route_poll_ms: 200       # how often the route command is checked for completion

# Run a command when an unattended worker pane's turn ends (done, waiting or
# check). Runs detached outside the worktree with TMPDIR removed. Global config
# only; when active, workmux failover does not start for worker panes.
# on_turn_end:
#   command: "~/.aiglobal/bin/fleet-worker finish --hook"
#   timeout: 10m             # default
#   enabled: true            # default once a command is set; false turns it off
#   orchestrators: true      # also run for orchestrator panes (default: false)

# Shared settings for approval and usage-limit message matching.
# turn_end:
#   scan_lines: 12
#   max_reason_chars: 200
#   message_markers: ["⏺", "●", "✦"]

#-------------------------------------------------------------------------------
# Sidebar
#-------------------------------------------------------------------------------

# sidebar:
#   # Position: left (default) or top.
#   position: left
#
#   # Left sidebar width: absolute columns or percentage of terminal width.
#   # Default: "10%" (clamped to 25-50 columns).
#   # Explicit values are not clamped (minimum 10 columns).
#   width: 40       # absolute columns
#   # width: "15%"  # percentage of terminal width
#
#   # Top bar height in rows.
#   height: 3
#
#   # Layout mode for the left sidebar: "compact" or "tiles" (cards).
#   # Default: "tiles". Can be toggled at runtime with 'v' key.
#   layout: tiles
#
#   # Enter action: "focus" (default) focuses the agent pane; "select" shows
#   # its window while keeping focus in the sidebar. Press 'o' to focus the pane.
#   enter_action: focus
#
#   # Row ordering: "recency" (default), "priority" or "window".
#   sort: recency
#
#   # Group agents into labeled sections: "project" or "session". Unset keeps
#   # one flat list; the 't' key switches at runtime. Headers are rendered only
#   # in left sidebars.
#   group_by: project
#
#   # Dim agents classified as stale using `stale_after`. Default: true.
#   dim_stale: true
#
#   # While grouped, fold each group's stale agents behind a toggle and move
#   # groups holding nothing but stale agents below the rest. Default: true.
#   collapse_stale: true
#
#   horizontal:
#     item_width: 24  # horizontal chip width in columns, clamped 12-80
#
#   templates:
#     horizontal:
#       - "{status_icon} {primary} {pane_suffix} {fill} {elapsed}"
#       - "{secondary} {fill} {git_stats}"
#       - "{pane_title}"
#     # Used while grouping is on. Anything left out falls back to the template
#     # above it, then to the built-in grouped default.
#     grouped:
#       # Group header row; accepts {group}, {group_count}, {fill} and #[...].
#       header: "{group} {fill} {group_count}"
#       tiles:
#         - "{primary} {pane_suffix} {fill} {pr_number} {pr_checks} {elapsed}"
#         - "{pane_title} {fill} {git_stats}"

#-------------------------------------------------------------------------------
# Sandbox
#-------------------------------------------------------------------------------

# sandbox:
#   enabled: false
#   backend: lima
#   # host_commands: ["just", "cargo", "npm"]
#   # container:
#   #   runtime: docker          # docker | podman | apple-container
#   #   # memory: 16G            # VM memory limit (apple-container default: 16G)
#   #   # cpus: 4                # VM CPU count (only passed when set)
#   #   # OCI runtime to run under (docker/local Podman --runtime). Unset omits
#   #   # the flag and uses the engine's configured default.
#   #   # Set to e.g. "kata" for VM-based isolation (runtime must be installed
#   #   # and registered). GLOBAL-ONLY: ignored in a project .workmux.yaml.
#   #   # oci_runtime: kata
#   #   # Extra capabilities / security options (docker/podman --cap-add /
#   #   # --security-opt). Empty by default and GLOBAL-ONLY. Permissive values
#   #   # weaken host-kernel container isolation unless paired with a VM runtime.
#   #   # Main use: docker-in-docker under oci_runtime: kata.
#   #   # cap_add: [ALL]
#   #   # security_opt: [seccomp=unconfined, apparmor=unconfined, systempaths=unconfined]
#   #   # Mask files out of the worktree bind mounts (paths relative to the
#   #   # worktree root). Each listed file is shadowed by /dev/null so the
#   #   # sandboxed agent cannot read it. Missing files are skipped.
#   #   # GLOBAL-ONLY: ignored when set in a project .workmux.yaml.
#   #   # excluded_files:
#   #   #   - .env
#   #   #   - .env.local
#   # lima:
#   #   isolation: project
#   #   cpus: 4
#   #   memory: 4GiB
#   #   # Custom provision script (runs once on VM creation, as user).
#   #   # Use sudo for system commands.
#   #   # provision: |
#   #   #   sudo apt-get install -y ripgrep fd-find jq
#   # Extra mount points (read-only by default).
#   # Supports simple paths or detailed specs with guest_path and writable.
#   # extra_mounts:
#   #   - ~/my-notes
#   #   - host_path: ~/data
#   #     guest_path: /mnt/data
#   #     writable: true
#
# Web panel settings
# web:
#   # Fixed localhost port for the web panel and webhook addresses.
#   # port: 8080
#   # Allow signed webhook requests arriving over Tailscale (X-Forwarded-* or non-localhost Host).
#   # GLOBAL-ONLY: ignored in a project .workmux.yaml.
#   # webhooks_over_tailscale: false
"#;
