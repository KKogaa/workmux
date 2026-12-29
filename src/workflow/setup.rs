use anyhow::{Context, Result, anyhow};
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{MuxMode, WindowConfig};
use crate::multiplexer::{
    CreateSessionParams, CreateWindowInSessionParams, CreateWindowParams, HANDLE_ENV, Multiplexer,
    PaneSetupOptions, RUN_ID_ENV, WindowTarget,
};
use crate::{cmd, config, prompt::Prompt};
use tracing::{debug, info};

use super::file_ops::{handle_file_operations, symlink_claude_local_md};
use super::types::CreateResult;

pub fn resolve_window_placement_target(
    mux: &dyn Multiplexer,
    config: &config::Config,
) -> Result<Option<String>> {
    mux.resolve_window_placement_target(config.window_placement())
}

pub struct ProvisionedEnvironment {
    pub working_directory: PathBuf,
    pub post_create_hooks_run: usize,
}

pub fn apply_file_operations(
    options: &super::types::SetupOptions,
    worktree_path: &Path,
    project_root: &Path,
    config: &config::Config,
) -> Result<()> {
    if !options.run_file_ops {
        return Ok(());
    }
    let effective_working_dir = options.working_dir.as_deref().unwrap_or(worktree_path);
    let file_ops_source = options.config_root.as_deref().unwrap_or(project_root);

    handle_file_operations(file_ops_source, effective_working_dir, &config.files)
        .context("Failed to perform file operations")?;
    symlink_claude_local_md(file_ops_source, effective_working_dir)
        .context("Failed to auto-symlink CLAUDE.local.md")?;
    debug!(
        worktree = %effective_working_dir.display(),
        "apply_file_operations:file operations applied"
    );
    Ok(())
}

pub fn provision_environment(
    branch_name: &str,
    handle: &str,
    worktree_path: &Path,
    project_root: &Path,
    config: &config::Config,
    options: &super::types::SetupOptions,
    hook_output: cmd::ShellOutput,
) -> Result<ProvisionedEnvironment> {
    let effective_working_dir = options.working_dir.as_deref().unwrap_or(worktree_path);

    apply_file_operations(options, worktree_path, project_root, config)?;

    let mut hooks_run = 0;
    if options.run_hooks
        && let Some(post_create) = &config.post_create
        && !post_create.is_empty()
    {
        hooks_run = post_create.len();
        let abs_worktree_path = worktree_path
            .canonicalize()
            .unwrap_or_else(|_| worktree_path.to_path_buf());
        let abs_project_root = project_root
            .canonicalize()
            .unwrap_or_else(|_| project_root.to_path_buf());
        let abs_config_dir = effective_working_dir
            .canonicalize()
            .unwrap_or_else(|_| effective_working_dir.to_path_buf());
        let worktree_path_str = abs_worktree_path.to_string_lossy();
        let project_root_str = abs_project_root.to_string_lossy();
        let config_dir_str = abs_config_dir.to_string_lossy();
        let hook_env = [
            ("WORKMUX_HANDLE", handle),
            ("WM_HANDLE", handle),
            ("WM_WORKTREE_PATH", worktree_path_str.as_ref()),
            ("WM_PROJECT_ROOT", project_root_str.as_ref()),
            ("WM_CONFIG_DIR", config_dir_str.as_ref()),
        ];
        for (idx, command) in post_create.iter().enumerate() {
            info!(branch = branch_name, step = idx + 1, total = hooks_run, command = %command, "provision_environment:hook start");
            cmd::shell_command_with_env_mode(
                config.hook_shell.as_deref(),
                command,
                effective_working_dir,
                &hook_env,
                hook_output,
            )
            .with_context(|| format!("Failed to run post-create command: '{}'", command))?;
            info!(branch = branch_name, step = idx + 1, total = hooks_run, command = %command, "provision_environment:hook complete");
        }
    }

    Ok(ProvisionedEnvironment {
        working_directory: effective_working_dir.to_path_buf(),
        post_create_hooks_run: hooks_run,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn setup_environment(
    mux: &dyn Multiplexer,
    branch_name: &str,
    handle: &str,
    worktree_path: &Path,
    project_root: &Path,
    config: &config::Config,
    options: &super::types::SetupOptions,
    agent: Option<&str>,
    after_window: Option<String>,
) -> Result<CreateResult> {
    let mut opened_panes = Vec::new();
    let result = open_environment(
        mux,
        branch_name,
        handle,
        worktree_path,
        project_root,
        config,
        options,
        agent,
        after_window,
        &mut opened_panes,
    );
    match result {
        Err(error) if options.bot.is_some() => Err(close_failed_bot_work(
            mux,
            &opened_panes,
            worktree_path,
            error,
        )),
        result => result,
    }
}

fn close_failed_bot_work(
    mux: &dyn Multiplexer,
    opened_panes: &[String],
    worktree_path: &Path,
    error: anyhow::Error,
) -> anyhow::Error {
    let still_open: Vec<&str> = opened_panes
        .iter()
        .filter(|pane_id| {
            close_window_of(mux, pane_id)
                .inspect_err(|error| tracing::warn!(pane_id, %error, "failed to close the window of a failed start"))
                .is_err()
        })
        .map(String::as_str)
        .collect();
    let kept = format!("The worktree was kept at {}", worktree_path.display());
    if still_open.is_empty() {
        return error.context(kept);
    }
    error.context(format!(
        "{kept}, and its window is still open ({})",
        still_open.join(", ")
    ))
}

fn close_window_of(mux: &dyn Multiplexer, pane_id: &str) -> Result<()> {
    let window_id = mux
        .get_live_pane_info(pane_id)?
        .and_then(|pane| pane.window_id);
    match window_id {
        Some(id) => mux.kill_window_target(&WindowTarget {
            full_name: String::new(),
            parent_session: None,
            window_id: Some(id),
        }),
        None => mux.kill_pane(pane_id),
    }
}

#[allow(clippy::too_many_arguments)]
fn open_environment(
    mux: &dyn Multiplexer,
    branch_name: &str,
    handle: &str,
    worktree_path: &Path,
    project_root: &Path,
    config: &config::Config,
    options: &super::types::SetupOptions,
    agent: Option<&str>,
    after_window: Option<String>,
    opened_panes: &mut Vec<String>,
) -> Result<CreateResult> {
    debug!(
        branch = branch_name,
        handle = handle,
        path = %worktree_path.display(),
        run_hooks = options.run_hooks,
        run_file_ops = options.run_file_ops,
        "setup_environment:start"
    );
    let prefix = config.window_prefix();
    let provisioned = provision_environment(
        branch_name,
        handle,
        worktree_path,
        project_root,
        config,
        options,
        cmd::ShellOutput::Inherit,
    )?;
    let effective_working_dir = provisioned.working_directory.as_path();
    let hooks_run = provisioned.post_create_hooks_run;

    let window_plans: Vec<WindowConfig> = if let Some(windows) = &config.windows {
        windows.clone()
    } else {
        let panes = config.panes.clone();
        vec![WindowConfig { name: None, panes }]
    };

    let all_panes: Vec<config::PaneConfig> = window_plans
        .iter()
        .flat_map(|w| w.panes.as_deref().unwrap_or(&[]).iter().cloned())
        .collect();
    let all_resolved_panes = resolve_pane_configuration(&all_panes, config, agent);

    if options.prompt_file_path.is_some() {
        validate_prompt_consumption(&all_resolved_panes, agent, config, options)?;
    }

    let lima_vm_name = pre_boot_lima_vm(
        mux,
        config,
        &all_resolved_panes,
        effective_working_dir,
        worktree_path,
        options,
        agent,
    )?;

    let target_window_name = options.target_window_name.as_deref().unwrap_or(handle);
    let target_session_name = options.target_session_name.as_deref().unwrap_or(handle);
    let agent_command = all_resolved_panes
        .iter()
        .find_map(|p| p.command.as_deref())
        .or(agent);
    let parsed_meta = crate::costs::parse::resolve_run_meta(
        agent_command,
        options.label.as_deref(),
        &options.run_meta,
    );
    let initial_title = crate::agent_display::format_pane_title(
        parsed_meta.agent.as_deref(),
        branch_name,
        target_window_name,
        false,
    );
    let run_id = options
        .run_meta
        .run_id
        .clone()
        .unwrap_or_else(crate::costs::new_run_id);
    let pane_setup_options = PaneSetupOptions {
        run_commands: options.run_pane_commands,
        prompt_file_path: options.prompt_file_path.as_deref(),
        worktree_root: Some(worktree_path),
        lima_vm_name: lima_vm_name.as_deref(),
        resume_mode: options.resume_mode.clone(),
        sandbox_supervisor: None,
        path_prefix: None,
        agent_env: vec![
            (RUN_ID_ENV, run_id.clone()),
            (HANDLE_ENV, handle.to_string()),
        ],
        codemaxxing: options.codemaxxing || crate::codemaxxing::enabled_for_dir(worktree_path),
        initial_title: Some(&initial_title),
    };
    let mux_target_full_name = match options.mode {
        MuxMode::Window => crate::multiplexer::util::prefixed(prefix, target_window_name),
        MuxMode::Session => crate::multiplexer::util::prefixed(prefix, target_session_name),
    };

    let mut focus_pane_id: Option<String> = None;
    let mut zoom_pane_id: Option<String> = None;

    match options.mode {
        MuxMode::Window => {
            let panes = window_plans[0].panes.as_deref().unwrap_or(&[]);
            let resolved_panes = resolve_pane_configuration(panes, config, agent);

            let initial_pane_id = if let Some(parent_session) =
                options.window_session_name.as_deref()
            {
                crate::multiplexer::util::create_window_in_parent_session(
                    mux,
                    parent_session,
                    &mux_target_full_name,
                    effective_working_dir,
                )?
            } else {
                let placement_window_id = if after_window.is_some() {
                    None
                } else {
                    resolve_window_placement_target(mux, config)?
                };
                let insertion_target = after_window.as_deref().or(placement_window_id.as_deref());
                mux.create_window(CreateWindowParams {
                    prefix,
                    name: target_window_name,
                    cwd: effective_working_dir,
                    after_window: insertion_target,
                })
                .context("Failed to create window")?
            };
            opened_panes.push(initial_pane_id.clone());
            info!(
                branch = branch_name,
                handle = handle,
                target = %mux_target_full_name,
                pane_id = %initial_pane_id,
                "setup_environment:window created"
            );

            if let Some(token) = options.window_token.as_deref() {
                mux.set_window_ownership(&initial_pane_id, token, options.primary_window)
                    .context("Failed to attach worktree identity to window")?;
            }

            if let Some(label) = options.label.as_deref() {
                mux.set_window_label(&initial_pane_id, label)
                    .context("Failed to attach label to window")?;
            }

            if let Some(role) = parsed_meta.agent.as_deref()
                && let Err(err) = mux.set_window_role(&initial_pane_id, role)
            {
                tracing::warn!(pane = %initial_pane_id, %err, "failed to attach role to window");
            }

            if let Some(model) = parsed_meta.model.as_deref()
                && let Err(err) = mux.set_window_model(&initial_pane_id, model)
            {
                tracing::warn!(pane = %initial_pane_id, %err, "failed to attach model to window");
            }

            if let Some(parent) = options.parent.as_ref() {
                mux.set_window_parent(&initial_pane_id, parent)
                    .context("Failed to record the orchestrator on the window")?;
            }

            if let Some(owner) = options.bot.as_ref() {
                mux.set_window_bot_owner(&initial_pane_id, owner)
                    .context("Failed to record the bot on the window")?;
            }

            let result = mux
                .setup_panes(
                    &initial_pane_id,
                    &resolved_panes,
                    effective_working_dir,
                    pane_setup_options,
                    config,
                    agent,
                )
                .context("Failed to setup panes")?;

            focus_pane_id = Some(result.focus_pane_id);
            zoom_pane_id = result.zoom_pane_id;
        }
        MuxMode::Session => {
            let session_full_name = crate::multiplexer::util::prefixed(prefix, target_session_name);

            for (i, window_plan) in window_plans.iter().enumerate() {
                let panes = window_plan.panes.as_deref().unwrap_or(&[]);
                let resolved_panes = resolve_pane_configuration(panes, config, agent);

                let initial_pane_id = if i == 0 {
                    let pane_id = mux
                        .create_session(CreateSessionParams {
                            prefix,
                            name: target_session_name,
                            cwd: effective_working_dir,
                            initial_window_name: window_plan.name.as_deref(),
                        })
                        .context("Failed to create session")?;
                    info!(
                        branch = branch_name,
                        handle = handle,
                        window = ?window_plan.name,
                        pane_id = %pane_id,
                        "setup_environment:session created (window 0)"
                    );
                    pane_id
                } else {
                    let pane_id = mux
                        .create_window_in_session(CreateWindowInSessionParams {
                            session_name: &session_full_name,
                            name: window_plan.name.as_deref(),
                            cwd: effective_working_dir,
                        })
                        .context("Failed to create window in session")?;
                    info!(
                        branch = branch_name,
                        handle = handle,
                        window = ?window_plan.name,
                        window_index = i,
                        pane_id = %pane_id,
                        "setup_environment:window created in session"
                    );
                    pane_id
                };
                opened_panes.push(initial_pane_id.clone());

                if let Some(parent) = options.parent.as_ref() {
                    mux.set_window_parent(&initial_pane_id, parent)
                        .context("Failed to record the orchestrator on the window")?;
                }

                if let Some(owner) = options.bot.as_ref() {
                    mux.set_window_bot_owner(&initial_pane_id, owner)
                        .context("Failed to record the bot on the window")?;
                }

                let result = mux
                    .setup_panes(
                        &initial_pane_id,
                        &resolved_panes,
                        effective_working_dir,
                        pane_setup_options.clone(),
                        config,
                        agent,
                    )
                    .context("Failed to setup panes")?;

                let has_explicit_focus = resolved_panes.iter().any(|p| p.focus || p.zoom);
                if i == 0 || has_explicit_focus {
                    focus_pane_id = Some(result.focus_pane_id);
                }

                if result.zoom_pane_id.is_some() {
                    zoom_pane_id = result.zoom_pane_id;
                }
            }
        }
    }

    let focus_pane_id = focus_pane_id.expect("at least one window must be created");
    debug!(
        branch = branch_name,
        focus_id = %focus_pane_id,
        "setup_environment:panes configured"
    );

    if options.focus_window {
        match options.mode {
            MuxMode::Window => {
                mux.select_pane(&focus_pane_id)?;
                if options.window_session_name.is_none() {
                    mux.select_window(prefix, target_window_name)?;
                }
            }
            MuxMode::Session => {
                mux.switch_to_pane(&focus_pane_id, None)?;
            }
        }
    }

    if let Some(ref zoom_id) = zoom_pane_id {
        mux.zoom_pane(zoom_id)?;
    }

    let project = project_root
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| crate::agent_display::extract_project_name(worktree_path));
    let recorded_agent_cmd = resolve_recorded_agent_command(&all_resolved_panes, config, agent);
    crate::costs::record_run_start_best_effort(crate::costs::RunStartInput {
        id: Some(run_id),
        project,
        repo: Some(project_root.to_path_buf()),
        worktree_path: worktree_path.to_path_buf(),
        branch: branch_name.to_string(),
        handle: Some(handle.to_string()),
        label: options.label.clone(),
        agent_command: recorded_agent_cmd,
        overrides: options.run_meta.clone(),
        spawned_by: options.parent.clone(),
        bot: options.bot.clone(),
        started_at: crate::costs::now_unix_secs(),
    });

    Ok(CreateResult {
        worktree_path: worktree_path.to_path_buf(),
        branch_name: branch_name.to_string(),
        post_create_hooks_run: hooks_run,
        base_branch: None,
        did_switch: false,
        resolved_handle: handle.to_string(),
        mux_target_full_name,
        mode: options.mode,
    })
}

#[allow(clippy::too_many_arguments)]
fn pre_boot_lima_vm(
    mux: &dyn crate::multiplexer::Multiplexer,
    config: &config::Config,
    panes: &[config::PaneConfig],
    working_dir: &Path,
    worktree_path: &Path,
    options: &super::types::SetupOptions,
    agent: Option<&str>,
) -> Result<Option<String>> {
    if !config.sandbox.is_enabled()
        || !matches!(
            config.sandbox.backend(),
            crate::config::SandboxBackend::Lima
        )
    {
        return Ok(None);
    }

    let shell = mux.get_default_shell()?;

    let any_pane_needs_lima = panes.iter().any(|pane_config| {
        let resolved = crate::multiplexer::util::resolve_pane_command_with_config(
            pane_config.command.as_deref(),
            options.run_pane_commands,
            options.prompt_file_path.as_deref(),
            working_dir,
            config,
            agent,
            &shell,
        );
        if resolved.is_none() {
            return false;
        }
        let is_agent_pane = resolved
            .as_ref()
            .is_some_and(|resolved| resolved.selected_agent.is_some());
        match config.sandbox.target() {
            crate::config::SandboxTarget::All => true,
            crate::config::SandboxTarget::Agent => is_agent_pane,
        }
    });

    if !any_pane_needs_lima {
        return Ok(None);
    }

    info!("pre-booting Lima VM before window creation");
    let vm_name = crate::sandbox::ensure_lima_vm(config, worktree_path)?;
    Ok(Some(vm_name))
}

fn resolve_effective_agent(config: &config::Config, cli_agent: Option<&str>) -> Option<String> {
    cli_agent
        .map(|agent| {
            config
                .agents
                .get(agent)
                .map(|entry| entry.command_or_default(agent))
                .unwrap_or_else(|| agent.to_string())
        })
        .or_else(|| config.agent.clone())
}

fn resolve_recorded_agent_command(
    panes: &[config::PaneConfig],
    config: &config::Config,
    cli_agent: Option<&str>,
) -> Option<String> {
    if let Some(effective) = resolve_effective_agent(config, cli_agent) {
        return Some(effective);
    }
    panes
        .iter()
        .filter_map(|pane| pane.command.as_deref())
        .find(|cmd| crate::multiplexer::agent::is_known_agent(cmd))
        .map(str::to_string)
}

fn pane_runs_agent(command: &str, agent_command: &str, agent_type: Option<&str>) -> bool {
    let trimmed = command.trim();
    trimmed == "<agent>"
        || (trimmed.starts_with("<agent:") && trimmed.ends_with('>'))
        || crate::multiplexer::agent::is_known_agent(command)
        || config::is_agent_command(command, agent_command)
        || agent_type.is_some_and(|kind| config::is_agent_command(command, kind))
}

pub fn resolve_pane_configuration(
    original_panes: &[config::PaneConfig],
    config: &config::Config,
    agent: Option<&str>,
) -> Vec<config::PaneConfig> {
    let Some(agent_cmd) = agent else {
        return original_panes.to_vec();
    };
    let resolved_agent = config
        .agents
        .get(agent_cmd)
        .map(|entry| entry.command_or_default(agent_cmd))
        .unwrap_or_else(|| agent_cmd.to_string());
    let injected_agent = "<agent>".to_string();

    if original_panes.iter().any(|pane| {
        pane.command
            .as_deref()
            .is_some_and(|cmd| pane_runs_agent(cmd, &resolved_agent, config.agent_type.as_deref()))
    }) {
        return original_panes.to_vec();
    }

    let mut panes = original_panes.to_vec();

    if let Some(focused) = panes
        .iter_mut()
        .find(|pane| pane.focus && pane.command.is_none())
    {
        focused.command = Some(injected_agent);
        return panes;
    }
    if let Some(first) = panes.iter_mut().find(|pane| pane.command.is_none()) {
        first.command = Some(injected_agent);
        return panes;
    }

    if panes.is_empty() {
        return vec![config::PaneConfig {
            command: Some(injected_agent),
            focus: true,
            ..Default::default()
        }];
    }

    panes
}

pub fn prompt_file_name(branch_name: &str) -> String {
    format!("PROMPT-{}.md", branch_name.replace(['/', '\\', ':'], "-"))
}

pub fn write_prompt_file(
    working_dir: Option<&Path>,
    branch_name: &str,
    prompt: &Prompt,
) -> Result<PathBuf> {
    let content = match prompt {
        Prompt::Inline(text) => text.clone(),
        Prompt::FromFile(path) => fs::read_to_string(path)
            .with_context(|| format!("Failed to read prompt file '{}'", path.display()))?,
    };

    let safe_branch_name = branch_name.replace(['/', '\\', ':'], "-");

    let prompt_path = if let Some(dir) = working_dir {
        let workmux_dir = dir.join(".workmux");
        fs::create_dir_all(&workmux_dir).with_context(|| {
            format!("Failed to create .workmux directory in '{}'", dir.display())
        })?;

        if let Some(exclude_path) = resolve_git_exclude_path(dir)
            && exclude_path.exists()
            && let Ok(content) = fs::read_to_string(&exclude_path)
            && !content.lines().any(|line| line.trim() == ".workmux/")
            && let Ok(mut file) = fs::OpenOptions::new().append(true).open(&exclude_path)
        {
            use std::io::Write;
            let _ = writeln!(file, "\n# workmux prompt files\n.workmux/");
        }

        workmux_dir.join(prompt_file_name(branch_name))
    } else {
        let prompt_filename = format!("workmux-prompt-{}.md", safe_branch_name);
        std::env::temp_dir().join(prompt_filename)
    };

    fs::write(&prompt_path, content)
        .with_context(|| format!("Failed to write prompt file '{}'", prompt_path.display()))?;
    Ok(prompt_path)
}

fn resolve_git_exclude_path(dir: &Path) -> Option<PathBuf> {
    let git_path = dir.join(".git");

    if git_path.is_dir() {
        Some(git_path.join("info/exclude"))
    } else if git_path.is_file() {
        let content = fs::read_to_string(&git_path).ok()?;
        let gitdir = content.strip_prefix("gitdir: ")?.trim();
        let gitdir = crate::util::normalize_path(&dir.join(gitdir));
        let main_git = gitdir.ancestors().nth(2)?;
        Some(main_git.join("info/exclude"))
    } else {
        None
    }
}

pub fn validate_prompt_consumption(
    panes: &[config::PaneConfig],
    cli_agent: Option<&str>,
    config: &config::Config,
    options: &super::types::SetupOptions,
) -> Result<()> {
    if !options.run_pane_commands {
        return Err(anyhow!(
            "Prompt provided (-p/-P/-e) but pane commands are disabled (--no-pane-cmds). \
             The prompt would be ignored."
        ));
    }

    let has_self_identifying_agent = panes.iter().any(|pane| {
        pane.command
            .as_deref()
            .is_some_and(crate::multiplexer::agent::is_known_agent)
    });

    if has_self_identifying_agent {
        return Ok(());
    }

    let effective_agent = resolve_effective_agent(config, cli_agent);

    let Some(agent_cmd) = effective_agent else {
        return Err(anyhow!(
            "Prompt provided but no agent is configured to consume it. \
             Set 'agent' in config or use -a/--agent flag."
        ));
    };

    let consumes_prompt = panes.iter().any(|pane| {
        pane.command
            .as_deref()
            .map(|cmd| pane_runs_agent(cmd, &agent_cmd, config.agent_type.as_deref()))
            .unwrap_or(false)
    });

    if !consumes_prompt {
        let commands: Vec<_> = panes
            .iter()
            .map(|p| p.command.as_deref().unwrap_or("<shell>"))
            .collect();

        return Err(anyhow!(
            "Prompt provided, but no pane is configured to run the agent '{}'.\n\
             Resolved pane commands: {:?}\n\
             Ensure your panes config includes '<agent>' or runs the configured agent.",
            agent_cmd,
            commands
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_pane_configuration_no_agent_returns_original() {
        let original_panes = vec![config::PaneConfig {
            command: Some("vim".to_string()),
            focus: true,
            ..Default::default()
        }];

        let result = resolve_pane_configuration(&original_panes, &config::Config::default(), None);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].command, Some("vim".to_string()));
    }

    #[test]
    fn resolve_pane_configuration_agent_placeholder_returns_original() {
        let original_panes = vec![config::PaneConfig {
            command: Some("<agent>".to_string()),
            focus: true,
            ..Default::default()
        }];

        let result = resolve_pane_configuration(
            &original_panes,
            &make_config_with_agent(Some("claude")),
            Some("claude"),
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].command, Some("<agent>".to_string()));
    }

    #[test]
    fn resolve_pane_configuration_preserves_explicit_commands() {
        let original_panes = vec![
            config::PaneConfig {
                command: Some("nvim".to_string()),
                ..Default::default()
            },
            config::PaneConfig {
                command: Some("npm run dev".to_string()),
                focus: true,
                ..Default::default()
            },
        ];

        let result = resolve_pane_configuration(
            &original_panes,
            &make_config_with_agent(Some("claude")),
            Some("claude"),
        );
        assert_eq!(result[0].command, Some("nvim".to_string()));
        assert_eq!(result[1].command, Some("npm run dev".to_string()));
    }

    #[test]
    fn resolve_pane_configuration_preserves_single_explicit_command() {
        let original_panes = vec![config::PaneConfig {
            command: Some("nvim".to_string()),
            ..Default::default()
        }];

        let result = resolve_pane_configuration(
            &original_panes,
            &make_config_with_agent(Some("pi")),
            Some("pi"),
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].command, Some("nvim".to_string()));
    }

    #[test]
    fn resolve_pane_configuration_agent_sets_focused_plain_shell_pane() {
        let original_panes = vec![
            config::PaneConfig {
                command: Some("nvim".to_string()),
                ..Default::default()
            },
            config::PaneConfig {
                focus: true,
                ..Default::default()
            },
        ];

        let result = resolve_pane_configuration(
            &original_panes,
            &make_config_with_agent(Some("claude")),
            Some("claude"),
        );
        assert_eq!(result[0].command, Some("nvim".to_string()));
        assert_eq!(result[1].command, Some("<agent>".to_string()));
    }

    #[test]
    fn resolve_pane_configuration_agent_sets_first_plain_shell_pane_when_no_focus() {
        let original_panes = vec![
            config::PaneConfig {
                command: Some("nvim".to_string()),
                ..Default::default()
            },
            config::PaneConfig::default(),
        ];

        let result = resolve_pane_configuration(
            &original_panes,
            &make_config_with_agent(Some("pi")),
            Some("pi"),
        );
        assert_eq!(result[0].command, Some("nvim".to_string()));
        assert_eq!(result[1].command, Some("<agent>".to_string()));
    }

    #[test]
    fn resolve_pane_configuration_agent_creates_new_pane_when_empty() {
        let result = resolve_pane_configuration(
            &[],
            &make_config_with_agent(Some("claude")),
            Some("claude"),
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].command, Some("<agent>".to_string()));
        assert!(result[0].focus);
    }

    #[test]
    fn resolve_pane_configuration_preserves_named_profile_selector() {
        let original_panes = vec![config::PaneConfig {
            command: Some("nvim".to_string()),
            focus: true,
            ..Default::default()
        }];
        let mut config = make_config_with_agent(Some("cc-work"));
        config.agents.insert(
            "cc-work".to_string(),
            config::AgentEntry {
                command: Some("claude".to_string()),
                agent_type: Some("claude".to_string()),
                args: vec!["-p".to_string()],
                env: std::collections::BTreeMap::new(),
            },
        );

        let result = resolve_pane_configuration(&original_panes, &config, Some("cc-work"));
        assert_eq!(result[0].command, Some("nvim".to_string()));
    }

    fn make_config_with_agent(agent: Option<&str>) -> config::Config {
        config::Config {
            agent: agent.map(|s| s.to_string()),
            ..Default::default()
        }
    }

    fn make_config_with_typed_agent(agent: &str, agent_type: &str) -> config::Config {
        config::Config {
            agent: Some(agent.to_string()),
            agent_type: Some(agent_type.to_string()),
            ..Default::default()
        }
    }

    fn make_options_with_prompt(run_pane_commands: bool) -> crate::workflow::types::SetupOptions {
        crate::workflow::types::SetupOptions {
            parent: None,
            bot: None,
            label: None,
            codemaxxing: false,
            run_meta: crate::costs::RunMetaOverrides::default(),
            run_hooks: true,
            run_file_ops: true,
            run_pane_commands,
            prompt_file_path: Some(std::path::PathBuf::from("/tmp/prompt.md")),
            focus_window: true,
            working_dir: None,
            config_root: None,
            open_if_exists: false,
            mode: crate::config::MuxMode::default(),
            target_window_name: None,
            target_session_name: None,
            window_session_name: None,
            window_token: None,
            primary_window: true,
            resume_mode: crate::multiplexer::types::ResumeMode::default(),
        }
    }

    fn prompt_pane(command: &str) -> config::PaneConfig {
        config::PaneConfig {
            command: Some(command.into()),
            focus: true,
            ..Default::default()
        }
    }

    fn split_prompt_pane(command: &str) -> config::PaneConfig {
        config::PaneConfig {
            command: Some(command.into()),
            split: Some(config::SplitDirection::Horizontal),
            ..Default::default()
        }
    }

    fn validate_prompt(
        panes: &[config::PaneConfig],
        cli_agent: Option<&str>,
        config: &config::Config,
        run_pane_commands: bool,
    ) -> anyhow::Result<()> {
        let options = make_options_with_prompt(run_pane_commands);
        super::validate_prompt_consumption(panes, cli_agent, config, &options)
    }

    #[test]
    fn validate_prompt_errors_when_pane_commands_disabled() {
        let panes = vec![prompt_pane("<agent>")];
        let config = make_config_with_agent(Some("claude"));

        let result = validate_prompt(&panes, None, &config, false);
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("pane commands are disabled")
        );
    }

    #[test]
    fn validate_prompt_errors_when_no_agent_configured() {
        let panes = vec![prompt_pane("vim")];
        let config = make_config_with_agent(None);

        let result = validate_prompt(&panes, None, &config, true);
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("no agent is configured")
        );
    }

    #[test]
    fn validate_prompt_errors_when_no_pane_runs_agent() {
        let panes = vec![
            config::PaneConfig {
                focus: true,
                ..Default::default()
            },
            split_prompt_pane("clear"),
        ];
        let config = make_config_with_agent(Some("claude"));

        let result = validate_prompt(&panes, None, &config, true);
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("no pane is configured to run the agent"));
        assert!(err_msg.contains("claude"));
    }

    #[test]
    fn validate_prompt_succeeds_with_agent_placeholder() {
        let panes = vec![prompt_pane("<agent>")];
        let config = make_config_with_agent(Some("claude"));

        assert!(validate_prompt(&panes, None, &config, true).is_ok());
    }

    #[test]
    fn validate_prompt_succeeds_with_matching_agent_command() {
        let panes = vec![prompt_pane("claude")];
        let config = make_config_with_agent(Some("claude"));

        assert!(validate_prompt(&panes, None, &config, true).is_ok());
    }

    #[test]
    fn validate_prompt_succeeds_with_typed_agent_wrapper() {
        let panes = vec![prompt_pane("claudeg --dangerously-skip-permissions")];
        let config =
            make_config_with_typed_agent("claudeg --dangerously-skip-permissions", "claude");

        assert!(validate_prompt(&panes, None, &config, true).is_ok());
    }

    #[test]
    fn validate_prompt_cli_agent_overrides_config() {
        let panes = vec![prompt_pane("my-custom-agent")];
        let config = make_config_with_agent(Some("claude"));

        assert!(validate_prompt(&panes, Some("my-custom-agent"), &config, true).is_ok());

        assert!(validate_prompt(&panes, None, &config, true).is_err());
    }

    #[test]
    fn validate_prompt_succeeds_when_any_pane_matches() {
        let panes = vec![
            config::PaneConfig {
                command: Some("vim".into()),
                ..Default::default()
            },
            config::PaneConfig {
                focus: true,
                ..split_prompt_pane("claude --verbose")
            },
        ];
        let config = make_config_with_agent(Some("claude"));

        assert!(validate_prompt(&panes, None, &config, true).is_ok());
    }

    #[test]
    fn validate_prompt_succeeds_with_known_agent_command() {
        let panes = vec![prompt_pane("codex --yolo")];
        let config = make_config_with_agent(None);

        assert!(validate_prompt(&panes, None, &config, true).is_ok());
    }

    #[test]
    fn validate_prompt_succeeds_with_quoted_env_agent_command() {
        let panes = vec![prompt_pane("env FOO='bar baz' claude --verbose")];
        let config = make_config_with_agent(Some("claude"));

        assert!(validate_prompt(&panes, None, &config, true).is_ok());
    }

    #[test]
    fn resolve_pane_configuration_typed_agent_returns_original() {
        let original_panes = vec![config::PaneConfig {
            command: Some("claudeg --dangerously-skip-permissions".to_string()),
            focus: true,
            ..Default::default()
        }];
        let config =
            make_config_with_typed_agent("claudeg --dangerously-skip-permissions", "claude");

        let result = resolve_pane_configuration(&original_panes, &config, None);
        assert_eq!(
            result[0].command.as_deref(),
            Some("claudeg --dangerously-skip-permissions")
        );
    }

    #[test]
    fn resolve_pane_configuration_known_agent_returns_original() {
        let original_panes = vec![
            config::PaneConfig {
                command: Some("claude --dangerously-skip-permissions".to_string()),
                focus: true,
                ..Default::default()
            },
            config::PaneConfig {
                command: Some("codex --yolo".to_string()),
                split: Some(config::SplitDirection::Vertical),
                ..Default::default()
            },
        ];
        let config = make_config_with_agent(Some("gemini"));

        let result = resolve_pane_configuration(&original_panes, &config, Some("gemini"));
        assert_eq!(
            result[0].command.as_deref(),
            Some("claude --dangerously-skip-permissions")
        );
        assert_eq!(result[1].command.as_deref(), Some("codex --yolo"));
    }

    #[test]
    fn write_prompt_file_sanitizes_branch_with_slashes() {
        use crate::prompt::Prompt;

        let branch_name = "feature/nested/add-login";
        let prompt = Prompt::Inline("test prompt content".to_string());

        let path = super::write_prompt_file(None, branch_name, &prompt)
            .expect("Should create prompt file");

        let filename = path.file_name().unwrap().to_str().unwrap();
        assert!(
            filename.contains("feature-nested-add-login"),
            "Expected sanitized branch name in filename, got: {}",
            filename
        );
        assert!(
            !filename.contains('/'),
            "Filename should not contain slashes"
        );

        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "test prompt content");

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn write_prompt_file_with_working_dir() {
        use crate::prompt::Prompt;
        use tempfile::TempDir;

        let temp = TempDir::new().unwrap();
        let branch_name = "feature/test";
        let prompt = Prompt::Inline("test prompt".to_string());

        let path = super::write_prompt_file(Some(temp.path()), branch_name, &prompt)
            .expect("Should create prompt file");

        assert!(path.starts_with(temp.path().join(".workmux")));
        assert!(
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .contains("PROMPT-feature-test")
        );

        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "test prompt");
    }
}
