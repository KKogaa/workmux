use crate::config::ApprovalConfig;
use crate::config::AutoNameConfig;
use crate::config::ChatConfig;
use crate::config::Config;
use crate::config::ContainerConfig;
use crate::config::CostsConfig;
use crate::config::DEFAULT_FOREMAN_MAX_ORCHESTRATORS;
use crate::config::DashboardConfig;
use crate::config::EventsConfig;
use crate::config::FileConfig;
use crate::config::HorizontalSidebarConfig;
use crate::config::LimaConfig;
use crate::config::LimitsConfig;
use crate::config::NotificationsConfig;
use crate::config::ReposConfig;
use crate::config::SandboxConfig;
use crate::config::SidebarConfig;
use crate::config::StatusIcons;
use crate::config::ThemeConfig;
use crate::config::ThemeScheme;
use crate::config::TurnEndConfig;
use crate::config::WorktreeNaming;
use crate::config::codemaxxing::project::merge_codemaxxing;
use crate::config::sidebar::merge_sidebar_templates;

impl Config {
    pub(super) fn merge(self, project: Self) -> Self {
        fn merge_vec_with_placeholder(
            global: Option<Vec<String>>,
            project: Option<Vec<String>>,
        ) -> Option<Vec<String>> {
            match project {
                Some(project_items) => {
                    let has_placeholder = project_items.iter().any(|s| s == "<global>");
                    if has_placeholder {
                        let global_items = global.unwrap_or_default();
                        let mut result = Vec::new();
                        for item in project_items {
                            if item == "<global>" {
                                result.extend(global_items.clone());
                            } else {
                                result.push(item);
                            }
                        }
                        Some(result)
                    } else {
                        Some(project_items)
                    }
                }
                None => global,
            }
        }

        let project_has_windows = project.windows.is_some();

        macro_rules! merge_options {
            ($global:expr, $project:expr, $($field:ident),+ $(,)?) => {
                Self {
                    $($field: $project.$field.or($global.$field),)+
                    ..Default::default()
                }
            };
        }

        let mut merged = merge_options!(
            self,
            project,
            main_branch,
            base_branch,
            worktree_dir,
            window_prefix,
            hook_shell,
            agent,
            merge_strategy,
            merge_keep,
            confirm_unmerged_removal,
            worktree_prefix,
            panes,
            windows,
            status_format,
            track_agents,
            nerdfont,
            auto_update_check,
            prompt_file_only,
            stale_after_secs,
            placement,
        );

        merged.layouts = match (self.layouts, project.layouts) {
            (Some(mut global), Some(proj)) => {
                global.extend(proj);
                Some(global)
            }
            (global, proj) => proj.or(global),
        };

        merged.auto_name = match (self.auto_name, project.auto_name) {
            (Some(global), Some(project)) => {
                if project.command.is_some() {
                    tracing::warn!(
                        "auto_name.command in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                Some(AutoNameConfig {
                    command: global.command,
                    model: project.model.or(global.model),
                    system_prompt: project.system_prompt.or(global.system_prompt),
                    background: project.background.or(global.background),
                })
            }
            (Some(global), None) => Some(global),
            (None, Some(project)) => {
                if project.command.is_some() {
                    tracing::warn!(
                        "auto_name.command in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                Some(AutoNameConfig {
                    command: None,
                    model: project.model,
                    system_prompt: project.system_prompt,
                    background: project.background,
                })
            }
            (None, None) => None,
        };

        if merged.windows.is_some() && merged.panes.is_some() {
            if project_has_windows {
                merged.panes = None;
            } else {
                merged.windows = None;
            }
        }

        merged.worktree_naming = if project.worktree_naming != WorktreeNaming::default() {
            project.worktree_naming
        } else {
            self.worktree_naming
        };

        merged.theme = ThemeConfig {
            scheme: if project.theme.scheme != ThemeScheme::Default {
                project.theme.scheme
            } else {
                self.theme.scheme
            },
            mode: project.theme.mode.or(self.theme.mode),
            custom: project.theme.custom.or(self.theme.custom),
        };

        merged.mode = project.mode.or(self.mode);

        merged.default_session = project.default_session.or(self.default_session);
        merged.parent_session = project.parent_session.or(self.parent_session);

        merged.window_placement = project.window_placement.or(self.window_placement);

        merged.post_create = merge_vec_with_placeholder(self.post_create, project.post_create);
        merged.pre_merge = merge_vec_with_placeholder(self.pre_merge, project.pre_merge);
        merged.pre_remove = merge_vec_with_placeholder(self.pre_remove, project.pre_remove);

        merged.files = FileConfig {
            copy: merge_vec_with_placeholder(self.files.copy, project.files.copy),
            symlink: merge_vec_with_placeholder(self.files.symlink, project.files.symlink),
        };

        merged.remote_files = FileConfig {
            copy: merge_vec_with_placeholder(self.remote_files.copy, project.remote_files.copy),
            symlink: merge_vec_with_placeholder(
                self.remote_files.symlink,
                project.remote_files.symlink,
            ),
        };

        merged.status_icons = StatusIcons {
            working: project.status_icons.working.or(self.status_icons.working),
            waiting: project.status_icons.waiting.or(self.status_icons.waiting),
            check: project.status_icons.check.or(self.status_icons.check),
            done: project.status_icons.done.or(self.status_icons.done),
            idle: project.status_icons.idle.or(self.status_icons.idle),
        };

        merged.dashboard = DashboardConfig {
            input_exit_key: project
                .dashboard
                .input_exit_key
                .or(self.dashboard.input_exit_key),
            worktrees_tab: project
                .dashboard
                .worktrees_tab
                .or(self.dashboard.worktrees_tab),
            commit: project.dashboard.commit.or(self.dashboard.commit),
            merge: project.dashboard.merge.or(self.dashboard.merge),
            layout: project.dashboard.layout.or(self.dashboard.layout),
            preview_size: project
                .dashboard
                .preview_size
                .or(self.dashboard.preview_size),
            show_check_counts: project
                .dashboard
                .show_check_counts
                .or(self.dashboard.show_check_counts),
            agent_columns: project
                .dashboard
                .agent_columns
                .or(self.dashboard.agent_columns),
            worktree_columns: project
                .dashboard
                .worktree_columns
                .or(self.dashboard.worktree_columns),
            sort_mode: project.dashboard.sort_mode.or(self.dashboard.sort_mode),
            usage_command: project
                .dashboard
                .usage_command
                .or(project.dashboard.status_command)
                .or(self.dashboard.usage_command)
                .or(self.dashboard.status_command),
            resurrect_interval: project
                .dashboard
                .resurrect_interval
                .or(self.dashboard.resurrect_interval),
            usage_interval: project
                .dashboard
                .usage_interval
                .or(project.dashboard.status_interval)
                .or(self.dashboard.usage_interval)
                .or(self.dashboard.status_interval),
            usage_timeout: project
                .dashboard
                .usage_timeout
                .or(project.dashboard.status_timeout)
                .or(self.dashboard.usage_timeout)
                .or(self.dashboard.status_timeout),
            usage_block_at_pct: project
                .dashboard
                .usage_block_at_pct
                .or(self.dashboard.usage_block_at_pct),
            status_command: None,
            status_interval: None,
            status_timeout: None,
        };

        merged.approval = ApprovalConfig {
            patterns: project.approval.patterns.or(self.approval.patterns),
            approve_text: project.approval.approve_text.or(self.approval.approve_text),
            merge_text: project.approval.merge_text.or(self.approval.merge_text),
        };

        merged.limits = LimitsConfig {
            enabled: project.limits.enabled.or(self.limits.enabled),
            patterns: project.limits.patterns.or(self.limits.patterns),
        };

        merged.turn_end = TurnEndConfig {
            scan_lines: project.turn_end.scan_lines.or(self.turn_end.scan_lines),
            max_reason_chars: project
                .turn_end
                .max_reason_chars
                .or(self.turn_end.max_reason_chars),
            message_markers: project
                .turn_end
                .message_markers
                .or(self.turn_end.message_markers),
        };

        merged.costs = CostsConfig {
            command: project.costs.command.or(self.costs.command),
            interval: project.costs.interval.or(self.costs.interval),
            timeout: project.costs.timeout.or(self.costs.timeout),
            output_limit_bytes: project
                .costs
                .output_limit_bytes
                .or(self.costs.output_limit_bytes),
            stderr_limit_bytes: project
                .costs
                .stderr_limit_bytes
                .or(self.costs.stderr_limit_bytes),
            poll_interval_ms: project
                .costs
                .poll_interval_ms
                .or(self.costs.poll_interval_ms),
        };

        merged.sidebar = SidebarConfig {
            views: self.sidebar.views.clone(),
            position: project.sidebar.position.or(self.sidebar.position),
            width: project.sidebar.width.or(self.sidebar.width),
            height: project.sidebar.height.or(self.sidebar.height),
            layout: project.sidebar.layout.or(self.sidebar.layout),
            enter_action: project.sidebar.enter_action.or(self.sidebar.enter_action),
            horizontal: HorizontalSidebarConfig {
                item_width: project
                    .sidebar
                    .horizontal
                    .item_width
                    .or(self.sidebar.horizontal.item_width),
            },
            templates: merge_sidebar_templates(
                self.sidebar.templates.as_ref(),
                project.sidebar.templates.as_ref(),
            ),
            git_status: self.sidebar.git_status,
            agent_icons: match (
                self.sidebar.agent_icons.clone(),
                project.sidebar.agent_icons.clone(),
            ) {
                (Some(mut global), Some(proj)) => {
                    global.extend(proj);
                    Some(global)
                }
                (g, p) => p.or(g),
            },
            sort: project.sidebar.sort.or(self.sidebar.sort),
            group_by: project.sidebar.group_by.or(self.sidebar.group_by),
            dim_stale: project.sidebar.dim_stale.or(self.sidebar.dim_stale),
            collapse_stale: project
                .sidebar
                .collapse_stale
                .or(self.sidebar.collapse_stale),
        };

        merged.sandbox = SandboxConfig {
            enabled: project.sandbox.enabled.or(self.sandbox.enabled),
            backend: project
                .sandbox
                .backend
                .clone()
                .or(self.sandbox.backend.clone()),
            target: project
                .sandbox
                .target
                .clone()
                .or(self.sandbox.target.clone()),
            image: project.sandbox.image.clone().or(self.sandbox.image.clone()),
            env_passthrough: {
                if project.sandbox.env_passthrough.is_some() {
                    tracing::warn!(
                        "env_passthrough in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.env_passthrough.clone()
            },
            env: {
                if project.sandbox.env.is_some() {
                    tracing::warn!(
                        "env in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.env
            },
            rpc_host: {
                if project.sandbox.rpc_host.is_some() {
                    tracing::warn!(
                        "rpc_host in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.rpc_host.clone()
            },
            toolchain: project
                .sandbox
                .toolchain
                .clone()
                .or(self.sandbox.toolchain.clone()),
            host_commands: {
                if project.sandbox.host_commands.is_some() {
                    tracing::warn!(
                        "host_commands in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.host_commands.clone()
            },
            extra_mounts: {
                if project.sandbox.extra_mounts.is_some() {
                    tracing::warn!(
                        "extra_mounts in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.extra_mounts.clone()
            },
            agent_config_dir: {
                if project.sandbox.agent_config_dir.is_some() {
                    tracing::warn!(
                        "agent_config_dir in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.agent_config_dir.clone()
            },
            lima: LimaConfig::merge(self.sandbox.lima, project.sandbox.lima),
            container: {
                if project.sandbox.container.devices.is_some() {
                    tracing::warn!(
                        "sandbox.container.devices in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                if project.sandbox.container.group_add.is_some() {
                    tracing::warn!(
                        "sandbox.container.group_add in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                if project.sandbox.container.oci_runtime.is_some() {
                    tracing::warn!(
                        "sandbox.container.oci_runtime in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                if project.sandbox.container.cap_add.is_some() {
                    tracing::warn!(
                        "sandbox.container.cap_add in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                if project.sandbox.container.security_opt.is_some() {
                    tracing::warn!(
                        "sandbox.container.security_opt in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                ContainerConfig::merge(self.sandbox.container, project.sandbox.container)
            },
            network: {
                if project.sandbox.network.policy.is_some()
                    || project.sandbox.network.allowed_domains.is_some()
                    || project.sandbox.network.max_connections.is_some()
                {
                    tracing::warn!(
                        "network in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.network.clone()
            },
            dangerously_allow_unsandboxed_host_exec: self
                .sandbox
                .dangerously_allow_unsandboxed_host_exec,
        };

        merged.agents = if !project.agents.is_empty() {
            tracing::warn!(
                "agents in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
            self.agents
        } else {
            self.agents
        };

        if !project.remotes.is_empty() {
            tracing::warn!(
                "remotes in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.remotes = self.remotes;

        if !project.github_accounts.is_empty() {
            tracing::warn!(
                "github_accounts in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.github_accounts = self.github_accounts;

        if !project.projects.is_empty() {
            tracing::warn!(
                "projects in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.projects = self.projects;

        if !project.orchestrator.is_empty() {
            tracing::warn!(
                "orchestrator in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.orchestrator = self.orchestrator;

        if project.chat != ChatConfig::default() {
            tracing::warn!(
                "chat in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.chat = self.chat;

        if project.notifications != NotificationsConfig::default() {
            tracing::warn!(
                "notifications in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.notifications = self.notifications;

        if project.repos != ReposConfig::default() {
            tracing::warn!(
                "repos in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.repos = self.repos;
        if project.events == EventsConfig::default() {
            merged.events = self.events;
        }
        if project.web.webhooks_over_tailscale.is_some() {
            tracing::warn!(
                "web.webhooks_over_tailscale in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        let global_webhooks = self.web.webhooks_over_tailscale;
        merged.web = project.web.or(self.web);
        merged.web.webhooks_over_tailscale = global_webhooks;
        merged.foreman.cycle_interval_secs = project
            .foreman
            .cycle_interval_secs
            .or(self.foreman.cycle_interval_secs);
        merged.foreman.boundary_poll_secs = project
            .foreman
            .boundary_poll_secs
            .or(self.foreman.boundary_poll_secs);
        merged.foreman.handover_timeout_secs = project
            .foreman
            .handover_timeout_secs
            .or(self.foreman.handover_timeout_secs);
        merged.foreman.idle_after_secs = project
            .foreman
            .idle_after_secs
            .or(self.foreman.idle_after_secs);
        merged.foreman.digest_at = project.foreman.digest_at.or(self.foreman.digest_at);
        merged.foreman.max_orchestrators = match project.foreman.max_orchestrators {
            Some(cap) => Some(
                cap.min(
                    self.foreman
                        .max_orchestrators
                        .unwrap_or(DEFAULT_FOREMAN_MAX_ORCHESTRATORS),
                ),
            ),
            None => self.foreman.max_orchestrators,
        };
        merged.foreman.window = self.foreman.window;
        merged.foreman.policy_command = self.foreman.policy_command;
        merged.foreman.watchdog_interval_secs = self.foreman.watchdog_interval_secs;
        merged.foreman.policy_timeout_secs = project
            .foreman
            .policy_timeout_secs
            .or(self.foreman.policy_timeout_secs);
        merged.foreman.breaker = self.foreman.breaker.tightened_by(&project.foreman.breaker);
        merged.foreman.thrash = self.foreman.thrash.tightened_by(&project.foreman.thrash);
        merged.failover = self.failover.clone();
        merged.on_turn_end = self.on_turn_end.clone();

        merged.codemaxxing = merge_codemaxxing(self.codemaxxing, project.codemaxxing);

        merged
    }
}

#[cfg(test)]
mod tests;
