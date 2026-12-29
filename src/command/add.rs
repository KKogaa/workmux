use crate::bot_start::{self, Caller, Grant};
use crate::bot_store::BotStore;
use crate::command::bot_loop;
use crate::config::MuxMode;
use crate::multiplexer::handle::mode_label;
use crate::multiplexer::{
    BackendType, Multiplexer, MuxHandle, WindowTarget, create_backend, detect_backend,
};
use crate::prompt::{Prompt, PromptDocument, foreach_from_frontmatter};
use crate::remote::{Placement, RemoteSpec};
use crate::spinner;
use crate::template::{
    TemplateEnv, WorktreeSpec, create_template_env, generate_worktree_specs, parse_foreach_matrix,
    render_prompt_body, validate_template_variables,
};
use crate::workflow::SetupOptions;
use crate::workflow::pr::{
    CheckoutRef, Forge, PrReference, detect_remote_branch, detect_remote_branch_dry_run,
};
use crate::workflow::prompt_loader::{PromptLoadArgs, load_prompt, parse_prompt_with_frontmatter};
use crate::{config, git, workflow};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{IsTerminal, Read};
#[cfg(unix)]
use std::os::fd::AsRawFd;

use super::args::PlacementArgs;
pub use super::args::{MultiArgs, PromptArgs, RescueArgs, SetupFlags};

const STDIN_INPUT_VAR: &str = "input";

const STDIN_MAX_BYTES: u64 = 10 * 1024 * 1024;

fn validate_agent_executable(config: &config::Config) -> Result<()> {
    if config.sandbox.is_enabled() {
        return Ok(());
    }
    let Some(command) = config.agent.as_deref() else {
        return Ok(());
    };
    if command.is_empty() {
        bail!("Agent command must not be empty");
    }
    if !command
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_.+/".contains(c))
        || (command.contains('/') && !std::path::Path::new(command).is_absolute())
    {
        return Ok(());
    }
    let found =
        config::resolve_executable_path(command).is_some_and(|path| which::which(path).is_ok());
    if !found {
        bail!(
            "Agent executable '{}' not found or not executable. Check --agent or your agent configuration.",
            command
        );
    }
    Ok(())
}

fn generate_branch_name_with_spinner(
    prompt_text: Option<&str>,
    config: &config::Config,
) -> Result<String> {
    let prompt_text = prompt_text.ok_or_else(|| anyhow!("Prompt is required for --auto-name"))?;

    let model = config.auto_name.as_ref().and_then(|c| c.model.as_deref());
    let system_prompt = config
        .auto_name
        .as_ref()
        .and_then(|c| c.system_prompt.as_deref());

    let config_command = config
        .auto_name
        .as_ref()
        .and_then(|c| c.command.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let profile_command = crate::multiplexer::agent::resolve_profile_with_type(
        config.agent.as_deref(),
        config.agent_type.as_deref(),
    )
    .auto_name_command();
    let effective_command = config_command.or(profile_command);

    tracing::info!(
        config_command = config_command,
        profile_command = profile_command,
        effective_command = effective_command,
        agent = config.agent.as_deref().unwrap_or("none"),
        "resolved auto-name command"
    );

    let program_name = effective_command
        .and_then(|cmd| cmd.split_whitespace().next())
        .unwrap_or("llm");
    let spinner_msg = format!("Generating branch name with {}", program_name);

    let generated = spinner::with_spinner(&spinner_msg, || {
        crate::llm::generate_branch_name(prompt_text, model, system_prompt, effective_command)
    })?;
    println!("  Branch: {}", generated);

    Ok(generated)
}

fn read_stdin_lines() -> Result<Vec<String>> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() || !stdin_has_data(&stdin)? {
        return Ok(Vec::new());
    }

    let mut buffer = String::new();
    stdin
        .take(STDIN_MAX_BYTES)
        .read_to_string(&mut buffer)
        .context("Failed to read from stdin")?;

    let lines: Vec<String> = buffer
        .lines()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    Ok(lines)
}

#[cfg(unix)]
fn stdin_has_data(stdin: &std::io::Stdin) -> Result<bool> {
    let fd = stdin.as_raw_fd();
    let mut poll_fd = libc::pollfd {
        fd,
        events: libc::POLLIN | libc::POLLHUP,
        revents: 0,
    };
    let ready = unsafe { libc::poll(&mut poll_fd, 1, 0) };
    if ready < 0 {
        return Err(std::io::Error::last_os_error()).context("Failed to poll stdin");
    }
    Ok(ready > 0)
}

#[cfg(not(unix))]
fn stdin_has_data(_stdin: &std::io::Stdin) -> Result<bool> {
    Ok(true)
}

fn is_jj_repo() -> Result<bool> {
    crate::jj::detect(&git::get_main_worktree_root()?, &git::get_git_common_dir()?)
}

fn check_preconditions(headless: bool) -> Result<()> {
    let is_git = git::is_git_repo()?;
    let mux = create_backend(detect_backend());
    let is_mux_running = headless || mux.is_running()?;

    if is_git && is_mux_running {
        return Ok(());
    }

    let mut errors = Vec::new();

    if !is_mux_running {
        errors.push(format!("{} is not running.", mux.name()));
    }
    if !is_git {
        let cwd = std::env::current_dir().unwrap_or_default();
        errors.push(format!("{}.", crate::jj::not_a_git_repository_error(&cwd)));
    }

    errors.push("".to_string());

    if !is_mux_running {
        errors.push(format!("Please start a {} session first.", mux.name()));
    }
    if !is_git {
        errors.push("Please run this command from within a git repository.".to_string());
    }

    Err(anyhow!(errors.join("\n")))
}

fn resolve_layout(config: &mut config::Config, layout_name: &str) -> Result<()> {
    let layouts = config.layouts.as_ref().ok_or_else(|| {
        anyhow!(
            "Layout '{}' requested but no layouts are defined in config",
            layout_name
        )
    })?;
    let layout = layouts.get(layout_name).ok_or_else(|| {
        let mut available: Vec<_> = layouts.keys().collect();
        available.sort();
        anyhow!(
            "Layout '{}' not found. Available layouts: {}",
            layout_name,
            available
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    config.panes = Some(layout.panes.clone());
    config.windows = None;
    Ok(())
}

#[derive(Serialize)]
struct HeadlessReceipt<'a> {
    schema_version: u32,
    handle: &'a str,
    branch: &'a str,
    worktree_path: &'a std::path::Path,
    working_directory: &'a std::path::Path,
    base_branch: Option<&'a str>,
    post_create_hooks_run: usize,
}

#[allow(clippy::too_many_arguments)]
fn run_headless(
    branch_name: Option<&str>,
    pr: Option<PrReference>,
    forge: Option<Forge>,
    auto_name: bool,
    base: Option<&str>,
    name: Option<&str>,
    target_name: Option<&str>,
    parent_session: Option<&str>,
    prompt: &PromptArgs,
    setup: &SetupFlags,
    rescue: &RescueArgs,
    multi: &MultiArgs,
    layout: Option<&str>,
    fork: Option<&str>,
    wait: bool,
    dry_run: bool,
    mode_override: Option<MuxMode>,
    json: bool,
    config_override: Option<&std::path::Path>,
) -> Result<()> {
    if crate::sandbox::guest::is_sandbox_guest() {
        bail!("--headless is not supported from inside a sandbox");
    }
    if auto_name {
        bail!("--auto-name cannot be used with --headless");
    }
    if target_name.is_some() || parent_session.is_some() || mode_override.is_some() {
        bail!("Multiplexer target options cannot be used with --headless");
    }
    if prompt.has_any() || prompt.prompt_file_only {
        bail!("Prompt options cannot be used with --headless");
    }
    if setup.no_pane_cmds
        || setup.background
        || setup.open_if_exists
        || setup.sandbox
        || setup.codemaxxing
        || setup.label.is_some()
        || !setup.meta.is_empty()
    {
        bail!(
            "Pane, background, open-existing, sandbox, codemaxxing, label, and meta options cannot be used with --headless"
        );
    }
    if rescue.with_changes || rescue.patch || rescue.include_untracked {
        bail!("Change rescue options cannot be used with --headless");
    }
    if !multi.agent.is_empty()
        || multi.count.is_some()
        || multi.foreach.is_some()
        || multi.max_concurrent.is_some()
    {
        bail!("Multi-worktree options cannot be used with --headless");
    }
    if layout.is_some() || fork.is_some() || wait || dry_run {
        bail!("Layout, fork, wait, and dry-run options cannot be used with --headless");
    }

    check_preconditions(true)?;
    let pr_checkout = pr
        .map(|pr_reference| pr_reference.resolve(forge, branch_name, false))
        .transpose()?;
    let branch_name = match &pr_checkout {
        Some(checkout) => checkout.local_branch.as_str(),
        None => branch_name.context("A branch name is required with --headless")?,
    };
    let (config, config_location) = config::Config::load_with_location(None, config_override)?;
    let mux = create_backend(detect_backend());
    let context = workflow::WorkflowContext::new(config, mux, config_location)?;
    if pr_checkout.is_none()
        && let Some((candidate_remote, _)) = branch_name.split_once('/')
        && git::remote_exists_in(candidate_remote, Some(&context.execution_dir))?
    {
        bail!(
            "--headless treats branch names as local and does not resolve remote branch '{}'; pass a local branch name",
            branch_name
        );
    }
    let handle = crate::naming::derive_handle(branch_name, name, &context.config)?;
    let configured_base = if base.is_none() && pr_checkout.is_none() {
        workflow::resolve_configured_base_branch(&context.config, &context.execution_dir)?
    } else {
        None
    };
    let resolved_base = match &pr_checkout {
        Some(checkout) => checkout.base_branch.as_deref(),
        None => base.or(configured_base.as_deref()),
    };
    let options = SetupOptions::new(!setup.no_hooks, !setup.no_file_ops, false);

    if !json {
        super::announce_hooks(
            &context.config,
            Some(&options),
            super::HookPhase::PostCreate,
        );
    }

    let result = workflow::create_headless(
        &context,
        workflow::CreateArgs {
            branch_name,
            handle: &handle,
            base_branch: resolved_base,
            remote_branch: pr_checkout
                .as_ref()
                .map(|checkout| checkout.remote_branch.as_str()),
            checkout_ref: pr_checkout.as_ref().map(|checkout| checkout.checkout_ref),
            prompt: None,
            options,
            mode_override: None,
            agent: None,
            is_explicit_name: name.is_some(),
            prompt_file_only: false,
            fork_source: None,
            rescue: None,
        },
        json,
    )
    .with_context(|| {
        format!(
            "Failed to provision headless worktree for branch '{}'",
            branch_name
        )
    })?;

    if json {
        let receipt = HeadlessReceipt {
            schema_version: 1,
            handle: &result.resolved_handle,
            branch: &result.branch_name,
            worktree_path: &result.worktree_path,
            working_directory: &result.working_directory,
            base_branch: result.base_branch.as_deref(),
            post_create_hooks_run: result.post_create_hooks_run,
        };
        println!("{}", serde_json::to_string(&receipt)?);
    } else {
        println!(
            "✓ Successfully provisioned headless worktree for '{}'\n  Worktree: {}\n  Working directory: {}",
            result.branch_name,
            result.worktree_path.display(),
            result.working_directory.display()
        );
    }
    Ok(())
}

pub fn check_placement(
    config: &config::Config,
    placement: &PlacementArgs,
) -> Result<Option<RemoteSpec>> {
    if crate::sandbox::guest::is_sandbox_guest() {
        if placement.is_set() {
            bail!("--remote and --local are not supported from inside a sandbox");
        }
        return Ok(None);
    }
    match crate::remote::resolve_placement(config, placement.remote_flag(), placement.local)? {
        Placement::Local => Ok(None),
        Placement::Remote(name) => Ok(Some(RemoteSpec::resolve(config, &name)?)),
    }
}

fn check_remote_options(spec: &RemoteSpec, options: &[(bool, &str)]) -> Result<()> {
    if let Some((_, option)) = options.iter().find(|(set, _)| *set) {
        bail!(
            "{option} is not supported for remote agents (remote '{}'); pass --local to \
             create a local agent",
            spec.name
        );
    }
    if detect_backend() != BackendType::Tmux {
        bail!("remote agents need tmux; pass --local to create a local agent");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    branch_name: Option<&str>,
    pr: Option<PrReference>,
    forge: Option<Forge>,
    auto_name: bool,
    base: Option<&str>,
    name: Option<String>,
    target_name: Option<String>,
    parent_session: Option<String>,
    prompt_args: PromptArgs,
    setup: SetupFlags,
    rescue: RescueArgs,
    multi: MultiArgs,
    layout: Option<String>,
    continue_session: bool,
    fork: Option<String>,
    wait: bool,
    dry_run: bool,
    mode_override: Option<MuxMode>,
    headless: bool,
    json: bool,
    config_override: Option<&std::path::Path>,
    remote: Option<RemoteSpec>,
    issue: Option<crate::issue_ref::IssueRef>,
) -> Result<()> {
    if rescue.with_changes {
        if base.is_some() {
            bail!(
                "--with-changes cannot be used with --base: the moved changes are relative to \
                 the current HEAD, so the new branch always starts from it"
            );
        }
        if pr.is_some() {
            bail!(
                "--with-changes cannot be used with --pr: the moved changes are relative to \
                 the current HEAD, not to the pull request"
            );
        }
    }
    if let Some(spec) = &remote {
        check_remote_options(
            spec,
            &[
                (headless, "--headless"),
                (pr.is_some(), "--pr"),
                (rescue.with_changes, "--with-changes"),
                (fork.is_some(), "--fork"),
                (continue_session, "--continue"),
                (setup.open_if_exists, "--open-if-exists"),
                (setup.sandbox, "--sandbox"),
                (setup.label.is_some(), "--label"),
                (!setup.meta.is_empty(), "--meta"),
                (target_name.is_some(), "--target-name"),
                (mode_override == Some(MuxMode::Session), "Session mode"),
                (dry_run, "--dry-run"),
            ],
        )?;
    }
    if headless {
        let caller = caller_allowed(&[(true, "--headless")])?;
        if issue.is_some() && caller == Caller::Person {
            eprintln!("--issue only applies to work a bot starts, so it was ignored.");
        }
        return run_headless(
            branch_name,
            pr,
            forge,
            auto_name,
            base,
            name.as_deref(),
            target_name.as_deref(),
            parent_session.as_deref(),
            &prompt_args,
            &setup,
            &rescue,
            &multi,
            layout.as_deref(),
            fork.as_deref(),
            wait,
            dry_run,
            mode_override,
            json,
            config_override,
        );
    }

    if crate::sandbox::guest::is_sandbox_guest()
        || crate::remote::node::spawn::session_parent().is_some()
    {
        if dry_run {
            bail!("--dry-run is not supported from inside a sandbox");
        }
        if layout.is_some() {
            bail!("--layout is not supported from inside a sandbox");
        }
        if continue_session {
            bail!("--continue is not supported from inside a sandbox");
        }
        if fork.is_some() {
            bail!("--fork is not supported from inside a sandbox");
        }
        if config_override.is_some() {
            bail!("--config is not supported from inside a sandbox");
        }
        if target_name.is_some() {
            bail!("--target-name is not supported from inside a sandbox");
        }
        if parent_session.is_some() {
            bail!("--parent-session is not supported from inside a sandbox");
        }
        if issue.is_some() {
            bail!("--issue is not supported from inside a sandbox");
        }
        return run_add_via_rpc(
            branch_name,
            auto_name,
            &prompt_args,
            &setup,
            &rescue,
            &multi,
            base,
            pr,
            name.as_deref(),
            wait,
            mode_override,
        );
    }

    let caller = caller_allowed(&[
        (remote.is_some(), "--remote"),
        (setup.open_if_exists, "--open-if-exists"),
        (multi.max_concurrent.is_some(), "--max-concurrent"),
        (setup.codemaxxing, "--codemaxxing"),
    ])?;

    if issue.is_some() && caller == Caller::Person {
        eprintln!("--issue only applies to work a bot starts, so it was ignored.");
    }

    if !dry_run {
        check_repo_allowed(&caller)?;
        check_preconditions(false)?;
    }

    let sandbox_override = setup.sandbox;

    let mut initial_config = config::Config::load_with_override(
        multi.agent.first().map(|s| s.as_str()),
        config_override,
    )?;

    if !dry_run && !headless {
        crate::command::daemon::ensure_if_configured(&initial_config);
    }

    let fork_source = if let Some(ref fork_arg) = fork {
        let agent_name = initial_config.agent.as_deref().unwrap_or("claude");
        let forker =
            crate::multiplexer::conversation::resolve_forker(agent_name).ok_or_else(|| {
                anyhow!(
                    "Agent '{}' does not support conversation forking",
                    agent_name
                )
            })?;

        let source_path = git::get_repo_root()?;
        let session = if fork_arg.is_empty() {
            forker
                .find_latest_conversation(&source_path)?
                .ok_or_else(|| {
                    anyhow!(
                        "No conversations found in current worktree.\n\
                     Path searched: {}",
                        source_path.display()
                    )
                })?
        } else {
            forker
                .find_conversation(&source_path, fork_arg)?
                .ok_or_else(|| {
                    anyhow!(
                        "No conversation matching '{}' found in current worktree",
                        fork_arg
                    )
                })?
        };
        Some(crate::workflow::types::ForkSource { forker, session })
    } else {
        None
    };
    let mode = mode_override.unwrap_or(initial_config.mode());
    if let Some(spec) = &remote {
        check_remote_options(spec, &[(mode == MuxMode::Session, "Session mode")])?;
    }

    if let Some(layout_name) = &layout {
        resolve_layout(&mut initial_config, layout_name)?;
    }

    let mut options = SetupOptions::new(!setup.no_hooks, !setup.no_file_ops, !setup.no_pane_cmds);
    options.focus_window = !setup.background;
    options.open_if_exists = setup.open_if_exists;
    options.label = setup.label.clone();
    let mux = create_backend(detect_backend());
    options.parent =
        crate::command::orchestrator::caller_orchestrator(mux.as_ref(), &initial_config);
    options.codemaxxing = setup.codemaxxing
        || crate::command::orchestrator::inherits_codemaxxing(
            mux.as_ref(),
            options.parent.as_ref(),
        );
    options.run_meta = crate::costs::RunMetaOverrides::from_pairs(&setup.meta)?;
    if let Some(run_id) = options.run_meta.run_id.as_deref() {
        crate::costs::RunLedger::open_default()?.ensure_unused_id(run_id)?;
    }
    options.mode = mode;
    if continue_session {
        options.resume_mode = crate::multiplexer::types::ResumeMode::Continue;
    }

    if auto_name && options.focus_window {
        let config = config::Config::load_with_override(
            multi.agent.first().map(|s| s.as_str()),
            config_override,
        )?;
        if config
            .auto_name
            .as_ref()
            .and_then(|c| c.background)
            .unwrap_or(false)
        {
            options.focus_window = false;
        }
    }
    if caller.bot_id().is_some() {
        options.focus_window = false;
    }

    let stdin_lines = read_stdin_lines()?;
    let has_stdin = !stdin_lines.is_empty();
    if rescue.with_changes {
        if has_stdin {
            bail!(
                "--with-changes creates a single worktree and cannot be used with branch names \
                 piped from stdin"
            );
        }
        preflight_change_transfer(&rescue, if auto_name { None } else { branch_name })?;
    }

    let is_explicit_multi =
        has_stdin || multi.foreach.is_some() || multi.count.is_some() || multi.agent.len() > 1;

    let mut checkout_ref = None;
    let mut pr_base_branch: Option<String> = None;
    let (final_branch_name, preloaded_prompt, remote_branch_for_pr, deferred_auto_name) =
        if auto_name {
            let use_editor = prompt_args.prompt.is_none() && prompt_args.prompt_file.is_none();

            if has_stdin && (prompt_args.prompt_editor || use_editor) {
                return Err(anyhow!(
                    "Cannot use interactive prompt editor when piping input from stdin.\n\
                    Please provide a prompt via --prompt or --prompt-file."
                ));
            }

            let prompt = load_prompt(&PromptLoadArgs {
                prompt_editor: use_editor || prompt_args.prompt_editor,
                prompt_inline: prompt_args.prompt.as_deref(),
                prompt_file: prompt_args.prompt_file.as_ref(),
            })?
            .ok_or_else(|| anyhow!("Prompt is required for --auto-name"))?;

            let prompt_doc_preview = parse_prompt_with_frontmatter(&prompt, true)?;
            let has_frontmatter_foreach = prompt_doc_preview.meta.foreach.is_some();

            if is_explicit_multi || has_frontmatter_foreach {
                ("deferred".to_string(), Some(prompt), None, true)
            } else {
                let prompt_text = prompt.read_content()?;
                let config = config::Config::load_with_override(
                    multi.agent.first().map(|s| s.as_str()),
                    config_override,
                )?;
                let generated = generate_branch_name_with_spinner(Some(&prompt_text), &config)?;
                (generated, Some(prompt), None, false)
            }
        } else if let Some(pr_reference) = pr {
            if is_jj_repo()? {
                bail!(
                    "Creating a workspace from a pull request is not supported in jj repositories. \
                     Fetch with 'jj git fetch' and use --base <bookmark>@<remote> instead."
                );
            }
            let result = pr_reference.resolve(forge, branch_name, dry_run)?;
            checkout_ref = Some(result.checkout_ref);
            pr_base_branch = result.base_branch;
            (result.local_branch, None, Some(result.remote_branch), false)
        } else {
            (
                branch_name
                    .expect("branch_name required when --pr and --auto-name not provided")
                    .to_string(),
                None,
                None,
                false,
            )
        };

    let branch_name = &final_branch_name;
    let cli_base = if remote_branch_for_pr.is_some() {
        None
    } else {
        base
    };

    if rescue.with_changes && multi.agent.len() > 1 {
        return Err(anyhow!(
            "--with-changes cannot be used with multiple --agent flags. Use zero or one --agent."
        ));
    }

    let has_multi_worktree = multi.agent.len() > 1
        || multi.count.is_some_and(|c| c > 1)
        || multi.foreach.is_some()
        || has_stdin;
    if name.is_some() && has_multi_worktree {
        return Err(anyhow!(
            "--name cannot be used with multi-worktree generation (multiple --agent, --count, --foreach, or stdin).\n\
             Use the default naming or set worktree_naming/worktree_prefix in config instead."
        ));
    }
    if (target_name.is_some() || parent_session.is_some()) && has_multi_worktree {
        return Err(anyhow!(
            "--target-name and --parent-session cannot be used with multi-worktree generation (multiple --agent, --count, --foreach, or stdin)."
        ));
    }

    let target_name = target_name
        .as_deref()
        .map(crate::naming::derive_target_name)
        .transpose()?;
    let parent_session = parent_session
        .as_deref()
        .map(crate::naming::validate_parent_session)
        .transpose()?;
    if mode == MuxMode::Session && parent_session.is_some() {
        return Err(anyhow!("--parent-session requires window mode"));
    }
    if mode == MuxMode::Session {
        options.target_session_name = target_name;
    } else {
        options.target_window_name = target_name;
        options.window_session_name = parent_session;
    }

    if multi.count.is_some() && multi.agent.len() > 1 {
        return Err(anyhow!(
            "--count can only be used with zero or one --agent, but {} were provided",
            multi.agent.len()
        ));
    }

    if remote.is_none() && !setup.no_pane_cmds && !sandbox_override && !dry_run {
        for agent in &multi.agent {
            let config = config::Config::load_with_override(Some(agent), config_override)?;
            validate_agent_executable(&config)?;
        }
    }

    let prompt_template = if let Some(p) = preloaded_prompt {
        Some(p)
    } else {
        load_prompt(&PromptLoadArgs {
            prompt_editor: prompt_args.prompt_editor,
            prompt_inline: prompt_args.prompt.as_deref(),
            prompt_file: prompt_args.prompt_file.as_ref(),
        })?
    };

    let prompt_doc = if let Some(ref prompt_src) = prompt_template {
        let implicit_editor =
            auto_name && prompt_args.prompt.is_none() && prompt_args.prompt_file.is_none();
        let from_editor_or_file = prompt_args.prompt_editor
            || implicit_editor
            || matches!(prompt_src, Prompt::FromFile(_));
        Some(parse_prompt_with_frontmatter(
            prompt_src,
            from_editor_or_file,
        )?)
    } else {
        None
    };

    let has_foreach_in_prompt = prompt_doc
        .as_ref()
        .and_then(|d| d.meta.foreach.as_ref())
        .is_some();

    if has_foreach_in_prompt && rescue.with_changes {
        bail!(
            "--with-changes creates a single worktree and cannot be used with a prompt that \
             declares 'foreach' in its frontmatter"
        );
    }

    if has_foreach_in_prompt && !multi.agent.is_empty() {
        return Err(anyhow!(
            "Cannot use --agent when 'foreach' is defined in the prompt frontmatter. \
            These multi-worktree generation methods are mutually exclusive."
        ));
    }

    let env = create_template_env();

    let (remote_branch, template_base_name) = if let Some(ref pr_remote) = remote_branch_for_pr {
        (Some(pr_remote.clone()), branch_name.to_string())
    } else if auto_name || rescue.with_changes {
        (None, branch_name.to_string())
    } else if dry_run || is_jj_repo()? {
        detect_remote_branch_dry_run(branch_name, cli_base)?
    } else {
        detect_remote_branch(branch_name, cli_base)?
    };
    if let (Some(spec), Some(remote_branch)) = (&remote, &remote_branch) {
        bail!(
            "remote agents start from a local commit; fetch '{remote_branch}' and pass a local \
             branch name with --base instead (remote '{}')",
            spec.name
        );
    }
    let resolved_base = if remote_branch.is_some() {
        pr_base_branch.as_deref()
    } else {
        cli_base
    };

    let effective_foreach_rows =
        determine_foreach_matrix(&multi, prompt_doc.as_ref(), stdin_lines)?;

    let specs = generate_worktree_specs(
        &template_base_name,
        &multi.agent,
        multi.count,
        effective_foreach_rows.as_deref(),
        &env,
        &multi.branch_template,
    )?;

    if specs.is_empty() {
        return Err(anyhow!("No worktree specifications were generated"));
    }
    let agent_from_foreach =
        multi.agent.is_empty() && specs.iter().any(|spec| spec.agent.is_some());
    bot_start::refuse_options(
        &caller,
        &[(agent_from_foreach, "an agent set by 'foreach'")],
    )?;
    if options.run_meta.run_id.is_some() && specs.len() > 1 {
        return Err(anyhow!(
            "--meta run_id names a single run, but this command would create {} worktrees",
            specs.len()
        ));
    }

    let prompt_template_enabled =
        effective_foreach_rows.is_some() || multi.count.is_some() || multi.agent.len() > 1;

    if prompt_template_enabled
        && let Some(doc) = &prompt_doc
        && let Some(first_spec) = specs.first()
    {
        validate_template_variables(&env, &doc.body, &first_spec.template_context)
            .context("Prompt template uses undefined variables")?;
    }

    let prompt_file_only =
        prompt_args.prompt_file_only || initial_config.prompt_file_only.unwrap_or(false);

    let grant = (!dry_run)
        .then(|| begin_for(mux.as_ref(), &caller, specs.len(), issue.as_ref()))
        .transpose()?;
    if let Some(bot_id) = grant.as_ref().and_then(Grant::direct_bot) {
        let bots = BotStore::new(&crate::xdg::state_dir()?);
        bot_loop::ensure_or_warn(mux.as_ref(), &bots, bot_id);
    }

    let mut plan = CreationPlan {
        specs: &specs,
        grant,
        resolved_base,
        remote_branch: remote_branch.as_deref(),
        checkout_ref,
        prompt_doc: prompt_doc.as_ref(),
        options,
        mode_override,
        env: &env,
        explicit_name: name.as_deref(),
        wait,
        dry_run,
        deferred_auto_name,
        max_concurrent: multi.max_concurrent,
        sandbox_override,
        prompt_file_only,
        prompt_template_enabled,
        layout: layout.as_deref(),
        fork_source,
        config_override,
        remote: remote.as_ref(),
        rescue: rescue.with_changes.then_some(&rescue),
    };
    plan.execute()
}

fn caller_allowed(refused: &[(bool, &str)]) -> Result<Caller> {
    let mux = create_backend(detect_backend());
    let caller = bot_start::caller(mux.as_ref())?;
    bot_start::refuse_options(&caller, refused)?;
    Ok(caller)
}

fn check_repo_allowed(caller: &Caller) -> Result<()> {
    let dir = std::env::current_dir().context("Failed to get current directory")?;
    let store = BotStore::new(&crate::xdg::state_dir()?);
    bot_start::check_allowed(&store, caller, bot_start::Kind::Worker, &dir)
}

fn begin_for(
    mux: &dyn Multiplexer,
    caller: &Caller,
    count: usize,
    issue: Option<&crate::issue_ref::IssueRef>,
) -> Result<Grant> {
    let dir = std::env::current_dir().context("Failed to get current directory")?;
    let store = BotStore::new(&crate::xdg::state_dir()?);
    let request = bot_start::Request {
        dir: &dir,
        kind: bot_start::Kind::Worker,
        count,
        issue,
    };
    bot_start::begin(mux, &store, caller, &request)
}

pub fn enter_repo(repo: &std::path::Path, prompt: &mut PromptArgs) -> Result<()> {
    if crate::sandbox::guest::is_sandbox_guest()
        || crate::remote::node::spawn::session_parent().is_some()
    {
        bail!("--repo is not supported from inside a sandbox");
    }
    let repo = crate::util::expand_tilde(&repo.to_string_lossy());
    prompt.prompt_file = prompt
        .prompt_file
        .as_deref()
        .map(std::path::absolute)
        .transpose()
        .context("Failed to resolve the prompt file")?;
    std::env::set_current_dir(&repo).with_context(|| format!("Failed to open {}", repo.display()))
}

fn preflight_change_transfer(rescue: &RescueArgs, branch_name: Option<&str>) -> Result<()> {
    let source = std::env::current_dir().context("Failed to get current directory")?;
    let has_tracked = git::has_tracked_changes(&source)?;
    let has_untracked = rescue.include_untracked && git::has_untracked_files(&source)?;
    if !has_tracked && !has_untracked {
        return Err(match branch_name {
            Some(branch) => anyhow!(
                "No uncommitted changes to move. Use 'workmux add {}' to create a clean worktree.",
                branch
            ),
            None => anyhow!("No uncommitted changes to move."),
        });
    }
    if let Some(branch) = branch_name
        && git::branch_exists(branch)?
    {
        bail!("Branch '{}' already exists.", branch);
    }
    Ok(())
}

fn source_has_unmoved_changes(
    source: &std::path::Path,
    worktree_base: &std::path::Path,
) -> Result<bool> {
    if git::has_tracked_changes(source)? {
        return Ok(true);
    }
    let worktree_base = worktree_base
        .canonicalize()
        .unwrap_or_else(|_| worktree_base.to_path_buf());
    Ok(git::untracked_paths(source)?
        .iter()
        .any(|path| !path.starts_with(&worktree_base)))
}

fn describe_transfer(rescue: &RescueArgs) -> &'static str {
    match (rescue.patch, rescue.include_untracked) {
        (true, _) => "selected hunks",
        (false, true) => "tracked changes and untracked files",
        (false, false) => "tracked changes",
    }
}

fn determine_foreach_matrix(
    multi: &MultiArgs,
    prompt_doc: Option<&PromptDocument>,
    stdin_lines: Vec<String>,
) -> Result<Option<Vec<BTreeMap<String, String>>>> {
    let has_stdin = !stdin_lines.is_empty();
    let has_frontmatter_foreach = prompt_doc.and_then(|d| d.meta.foreach.as_ref()).is_some();

    if has_stdin && multi.foreach.is_some() {
        return Err(anyhow!("Cannot use --foreach when piping input from stdin"));
    }

    if has_stdin {
        if has_frontmatter_foreach {
            eprintln!("Warning: stdin input overrides prompt frontmatter 'foreach'");
        }

        let rows = stdin_lines
            .into_iter()
            .map(|line| {
                let mut map = BTreeMap::new();

                map.insert(STDIN_INPUT_VAR.to_string(), line.clone());

                if line.starts_with('{')
                    && let Ok(Value::Object(obj)) = serde_json::from_str(&line)
                {
                    for (k, v) in obj {
                        let val_str = match v {
                            Value::String(s) => s,
                            Value::Null => String::new(),
                            other => other.to_string(),
                        };
                        map.insert(k, val_str);
                    }
                }

                map
            })
            .collect();

        return Ok(Some(rows));
    }

    match (
        &multi.foreach,
        prompt_doc.and_then(|d| d.meta.foreach.as_ref()),
    ) {
        (Some(cli_str), Some(_frontmatter_map)) => {
            eprintln!("Warning: --foreach overrides prompt frontmatter");
            Ok(Some(parse_foreach_matrix(cli_str)?))
        }
        (Some(cli_str), None) => Ok(Some(parse_foreach_matrix(cli_str)?)),
        (None, Some(frontmatter_map)) => Ok(Some(foreach_from_frontmatter(frontmatter_map)?)),
        (None, None) => Ok(None),
    }
}

const WORKER_POOL_POLL_MS: u64 = 250;

struct CreationPlan<'a> {
    specs: &'a [WorktreeSpec],
    grant: Option<Grant>,
    resolved_base: Option<&'a str>,
    remote_branch: Option<&'a str>,
    checkout_ref: Option<CheckoutRef>,
    prompt_doc: Option<&'a PromptDocument>,
    options: SetupOptions,
    mode_override: Option<MuxMode>,
    env: &'a TemplateEnv,
    explicit_name: Option<&'a str>,
    wait: bool,
    dry_run: bool,
    deferred_auto_name: bool,
    max_concurrent: Option<u32>,
    sandbox_override: bool,
    prompt_file_only: bool,
    prompt_template_enabled: bool,
    layout: Option<&'a str>,
    fork_source: Option<crate::workflow::types::ForkSource>,
    config_override: Option<&'a std::path::Path>,
    remote: Option<&'a RemoteSpec>,
    rescue: Option<&'a RescueArgs>,
}

impl<'a> CreationPlan<'a> {
    fn execute(&mut self) -> Result<()> {
        self.create_worktrees()
    }

    fn create_worktrees(&mut self) -> Result<()> {
        if self.specs.len() > 1 {
            if self.dry_run {
                println!("Dry run for {} worktrees:", self.specs.len());
            } else {
                println!("Preparing to create {} worktrees...", self.specs.len());
            }
        }

        let mux = create_backend(detect_backend());

        let mut created_targets = Vec::new();
        let mut targeted_waits = Vec::new();
        let mut active_targets: Vec<String> = Vec::new();
        let mut active_in_parent: Vec<WindowTarget> = Vec::new();
        let mode = self.options.mode;
        let mode_override = self.mode_override;

        for (i, spec) in self.specs.iter().enumerate() {
            if let Some(limit) = self.max_concurrent {
                let limit = limit as usize;
                if active_targets.len() + active_in_parent.len() >= limit {
                    loop {
                        if mode == MuxMode::Session {
                            let live_sessions = mux.get_all_session_names()?;
                            active_targets.retain(|t| live_sessions.contains(t));
                        } else {
                            active_targets = mux.filter_active_windows(&active_targets)?;
                        }
                        let mut live = Vec::new();
                        for target in active_in_parent.drain(..) {
                            if mux.window_target_exists(&target)? {
                                live.push(target);
                            }
                        }
                        active_in_parent = live;
                        if active_targets.len() + active_in_parent.len() < limit {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(WORKER_POOL_POLL_MS));
                    }
                }
            }
            let (mut config, config_location) =
                config::Config::load_with_location(spec.agent.as_deref(), self.config_override)?;
            if self.sandbox_override {
                config.sandbox.enabled = Some(true);
            }
            if config.sandbox.is_enabled() && !self.dry_run {
                crate::sandbox::notice::show_once();
            }

            if let Some(layout_name) = self.layout {
                resolve_layout(&mut config, layout_name)?;
            }

            let rendered_prompt = if let Some(doc) = self.prompt_doc {
                if self.prompt_template_enabled {
                    Some(
                        render_prompt_body(&doc.body, self.env, &spec.template_context)
                            .with_context(|| {
                                format!("Failed to render prompt for spec index {}", i)
                            })?,
                    )
                } else {
                    Some(doc.body.clone())
                }
            } else {
                None
            };

            let final_branch_name = if self.deferred_auto_name {
                generate_branch_name_with_spinner(rendered_prompt.as_deref(), &config)?
            } else {
                spec.branch_name.clone()
            };

            if self.specs.len() > 1 {
                let action = if self.dry_run {
                    "Worktree"
                } else {
                    "Creating worktree"
                };
                println!(
                    "\n--- [{}/{}] {}: {} ---",
                    i + 1,
                    self.specs.len(),
                    action,
                    final_branch_name
                );
            }

            let handle =
                crate::naming::derive_handle(&final_branch_name, self.explicit_name, &config)?;

            let prompt_for_spec = rendered_prompt.map(Prompt::Inline);

            let fork_for_spec = if i == self.specs.len() - 1 {
                self.fork_source.take()
            } else if let Some(ref fork) = self.fork_source {
                let agent_name = spec
                    .agent
                    .as_deref()
                    .or(config.agent.as_deref())
                    .unwrap_or("claude");
                crate::multiplexer::conversation::resolve_forker(agent_name).map(|forker| {
                    crate::workflow::types::ForkSource {
                        forker,
                        session: fork.session.clone(),
                    }
                })
            } else {
                None
            };

            let location = config_location.clone();
            let context = workflow::WorkflowContext::new(config, mux.clone(), config_location)?;
            let configured_base = if self.resolved_base.is_none()
                && self.remote_branch.is_none()
                && self.rescue.is_none()
            {
                workflow::resolve_configured_base_branch(&context.config, &context.execution_dir)?
            } else {
                None
            };
            let resolved_base = self.resolved_base.or(configured_base.as_deref());

            if self.dry_run {
                print_dry_run(
                    &context,
                    &final_branch_name,
                    &handle,
                    resolved_base,
                    self.remote_branch,
                    &self.options,
                    self.explicit_name.is_some(),
                    self.rescue,
                )?;
                continue;
            }

            super::announce_hooks(
                &context.config,
                Some(&self.options),
                super::HookPhase::PostCreate,
            );

            if let Some(remote) = self.remote {
                let remote = RemoteSpec::resolve(&context.config, &remote.name)?;
                let record = crate::remote::lifecycle::create(
                    &context,
                    &remote,
                    crate::remote::lifecycle::CreateRequest {
                        branch: &final_branch_name,
                        handle: &handle,
                        explicit_name: self.explicit_name.is_some(),
                        base: resolved_base,
                        prompt: prompt_for_spec.as_ref(),
                        agent: spec.agent.as_deref(),
                        location: location.as_ref(),
                        options: &self.options,
                        prompt_file_only: self.prompt_file_only,
                    },
                )
                .with_context(|| {
                    format!(
                        "Failed to create remote workspace for branch '{}' on '{}'",
                        final_branch_name, remote.name
                    )
                })?;
                let target = crate::remote::lifecycle::window_target(mux.as_ref(), &record)?;
                if self.wait
                    && let Some(target) = &target
                {
                    targeted_waits.push(target.clone());
                }
                if self.max_concurrent.is_some() {
                    match target.filter(|_| record.window_session.is_some()) {
                        Some(target) => active_in_parent.push(target),
                        None => active_targets.push(record.window_name.clone()),
                    }
                }
                println!(
                    "✓ Successfully created remote workspace and tmux window for '{}' on '{}'",
                    record.branch, record.remote
                );
                if let Some(base) = &record.base_label {
                    println!("  Base: {base}");
                }
                if let Some(path) = &record.remote_worktree {
                    println!("  Worktree: {}:{path}", record.remote);
                }
                println!("  Runs: {}", remote.runs_description());
                continue;
            }
            if let Some(record) = crate::remote::cache::claimed(
                &context.main_worktree_root,
                &handle,
                &final_branch_name,
            ) {
                if record.handle == handle {
                    bail!(
                        "'{handle}' is already a remote workspace on '{}'; pick another name \
                         with --name",
                        record.remote
                    );
                }
                bail!(
                    "Branch '{}' belongs to remote workspace '{}' on '{}'",
                    record.branch,
                    record.handle,
                    record.remote
                );
            }

            let mut options = self.options.clone();
            options.bot = self
                .grant
                .as_ref()
                .map(Grant::next_owner)
                .transpose()?
                .flatten();
            let result = workflow::create(
                &context,
                workflow::CreateArgs {
                    branch_name: &final_branch_name,
                    handle: &handle,
                    base_branch: resolved_base,
                    remote_branch: self.remote_branch,
                    checkout_ref: self.checkout_ref,
                    prompt: prompt_for_spec.as_ref(),
                    options,
                    mode_override,
                    agent: spec.agent.as_deref(),
                    is_explicit_name: self.explicit_name.is_some(),
                    prompt_file_only: self.prompt_file_only,
                    fork_source: fork_for_spec,
                    rescue: self.rescue.map(|rescue| workflow::ChangeTransfer {
                        source: context.execution_dir.clone(),
                        include_untracked: rescue.include_untracked,
                        patch: rescue.patch,
                    }),
                },
            )
            .with_context(|| {
                format!(
                    "Failed to create worktree environment for branch '{}'",
                    final_branch_name
                )
            })?;

            let full_window_name = result.mux_target_full_name.clone();

            let parent_target = (result.mode == MuxMode::Window)
                .then(|| {
                    git::get_worktree_window_session_in(
                        &result.resolved_handle,
                        Some(&context.execution_dir),
                    )
                })
                .flatten()
                .map(|session| WindowTarget::new(full_window_name.clone(), Some(session)));

            if self.wait {
                match &parent_target {
                    Some(target) => targeted_waits.push(target.clone()),
                    None => created_targets.push(full_window_name.clone()),
                }
            }

            if self.max_concurrent.is_some() {
                match parent_target {
                    Some(target) => active_in_parent.push(target),
                    None => active_targets.push(full_window_name),
                }
            }

            if result.post_create_hooks_run > 0 {
                println!("✓ Setup complete");
            }

            println!(
                "✓ Successfully created worktree and tmux {} for '{}'",
                mode_label(mode),
                result.branch_name
            );
            if let Some(ref base) = result.base_branch {
                println!("  Base: {}", base);
            }
            println!("  Worktree: {}", result.worktree_path.display());
            if self.rescue.is_some() {
                let source = &context.execution_dir;
                println!("✓ Moved uncommitted changes from {}", source.display());
                let worktree_base = context.worktree_base_dir()?;
                if source_has_unmoved_changes(source, &worktree_base)? {
                    println!("  Changes that were not moved remain in the original worktree");
                } else {
                    println!("  Original worktree is now clean");
                }
            }
        }

        self.grant = None;

        for target in targeted_waits {
            println!("Waiting for window '{}' to close...", target.full_name);
            while mux.is_running()? && mux.window_target_exists(&target)? {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }

        if self.wait && !created_targets.is_empty() {
            if mode == MuxMode::Session {
                for session_name in &created_targets {
                    mux.wait_until_session_closed(session_name)?;
                }
            } else {
                mux.wait_until_windows_closed(&created_targets)?;
            }
        }

        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn print_dry_run(
    context: &workflow::WorkflowContext,
    branch_name: &str,
    handle: &str,
    base_branch: Option<&str>,
    remote_branch: Option<&str>,
    options: &SetupOptions,
    is_explicit_name: bool,
    rescue: Option<&RescueArgs>,
) -> Result<()> {
    if context.config.panes.is_some() && context.config.windows.is_some() {
        bail!("Cannot specify both 'panes' and 'windows' in configuration.");
    }
    if let Some(windows) = &context.config.windows {
        if options.mode != MuxMode::Session {
            bail!(
                "'windows' configuration requires 'mode: session'. Either add 'mode: session' to your config or use --session flag."
            );
        }
        crate::config::validate_windows_config(windows)?;
    }
    if let Some(panes) = &context.config.panes {
        crate::config::validate_panes_config(panes)?;
    }

    let branch_exists = git::branch_exists_in(branch_name, Some(&context.execution_dir))?;
    let base = if let Some(remote) = remote_branch {
        remote.to_string()
    } else if branch_exists {
        "existing branch".to_string()
    } else if let Some(base) = base_branch.filter(|base| !base.trim().is_empty()) {
        base.to_string()
    } else if context.jj {
        crate::jj::default_base(&context.execution_dir)?
    } else {
        git::get_current_branch_in(&context.execution_dir)
            .context("Failed to determine the current branch to use as the base")?
    };

    let base_dir = context.worktree_base_dir()?;
    let worktree_path = base_dir.join(handle);
    let target_name = options.primary_mux_target_name(handle);
    let target = MuxHandle::new(
        context.mux.as_ref(),
        options.mode,
        &context.prefix,
        target_name,
    );

    println!("Worktree: {}", worktree_path.display());
    println!("Branch:   {}", branch_name);
    println!("Base:     {}", base.trim());
    println!(
        "Target:   {} ({})",
        target.full_name(),
        mode_label(options.mode)
    );
    if is_explicit_name {
        println!("Handle:   {}", handle);
    }
    if let Some(rescue) = rescue {
        println!(
            "Changes:  move {} from {}",
            describe_transfer(rescue),
            context.execution_dir.display()
        );
    }

    println!("\nFiles to copy or symlink:");
    if !options.run_file_ops {
        println!("  (disabled)");
    } else {
        let operations = workflow::file_ops::resolve_file_operations(
            &context.config_source_dir,
            &worktree_path,
            &context.config.files,
        )?;
        if operations.is_empty() {
            println!("  (none)");
        }
        for operation in operations {
            let source = operation
                .source
                .strip_prefix(&context.config_source_dir)
                .unwrap_or(&operation.source);
            let destination = operation
                .destination
                .strip_prefix(&worktree_path)
                .unwrap_or(&operation.destination);
            let kind = match operation.kind {
                workflow::file_ops::FileOperationKind::Copy => "copy",
                workflow::file_ops::FileOperationKind::Symlink => "symlink",
            };
            println!(
                "  {} -> {} ({})",
                source.display(),
                destination.display(),
                kind
            );
        }
    }

    println!("\nPost-create hooks:");
    if !options.run_hooks {
        println!("  (disabled)");
    } else if let Some(hooks) = &context.config.post_create {
        if hooks.is_empty() {
            println!("  (none)");
        }
        for hook in hooks {
            println!("  {}", hook);
        }
    } else {
        println!("  (none)");
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_add_via_rpc(
    branch_name: Option<&str>,
    auto_name: bool,
    prompt_args: &PromptArgs,
    setup: &SetupFlags,
    rescue: &RescueArgs,
    multi: &MultiArgs,
    base: Option<&str>,
    pr: Option<PrReference>,
    name: Option<&str>,
    wait: bool,
    mode_override: Option<MuxMode>,
) -> Result<()> {
    use crate::sandbox::rpc::{RpcClient, RpcRequest, RpcResponse};
    use crate::workflow::prompt_loader::{PromptLoadArgs, load_prompt};

    if base.is_some() {
        bail!("--base is not supported from inside a sandbox");
    }
    if pr.is_some() {
        bail!("--pr is not supported from inside a sandbox");
    }
    if name.is_some() {
        bail!("--name is not supported from inside a sandbox");
    }
    if wait {
        bail!("--wait is not supported from inside a sandbox");
    }
    if rescue.with_changes {
        bail!("--with-changes is not supported from inside a sandbox");
    }
    if !multi.agent.is_empty() {
        bail!("--agent is not supported from inside a sandbox (uses host config)");
    }
    if multi.count.is_some() {
        bail!(
            "--count is not supported from inside a sandbox. Call workmux add multiple times instead."
        );
    }
    if multi.foreach.is_some() {
        bail!("--foreach is not supported from inside a sandbox");
    }
    if mode_override.is_some() {
        bail!(
            "Mode overrides (--mode / --session) are not supported from inside a sandbox \
             (host controls mode via its config)"
        );
    }
    if prompt_args.prompt_file_only {
        bail!("--prompt-file-only is not supported from inside a sandbox");
    }
    if setup.label.is_some() {
        bail!("--label is not supported from inside a sandbox");
    }
    if !setup.meta.is_empty() {
        bail!("--meta is not supported from inside a sandbox");
    }

    let prompt_content = load_prompt(&PromptLoadArgs {
        prompt_editor: prompt_args.prompt_editor,
        prompt_inline: prompt_args.prompt.as_deref(),
        prompt_file: prompt_args.prompt_file.as_ref(),
    })?;
    let prompt_text = match prompt_content {
        Some(Prompt::Inline(text)) => Some(text),
        Some(Prompt::FromFile(path)) => Some(
            std::fs::read_to_string(&path)
                .with_context(|| format!("Failed to read prompt file: {}", path.display()))?,
        ),
        None => None,
    };

    let rpc_branch = if auto_name {
        None
    } else {
        branch_name.map(|s| s.to_string())
    };

    if let Some((root, parent)) = crate::remote::node::spawn::session_parent() {
        use crate::remote::node::{NodeRoot, spawn};
        let spawned = spawn::spawn(
            &NodeRoot::at(root)?,
            spawn::SpawnRequest {
                parent,
                branch: rpc_branch,
                prompt: prompt_text,
                background: setup.background,
            },
        )?;
        println!("✓ Spawned agent: {}", spawned.branch);
        return Ok(());
    }

    let mut client = RpcClient::from_env().context(
        "Failed to connect to host RPC server. Is this running inside a workmux sandbox?",
    )?;

    let resp = client.call(&RpcRequest::SpawnAgent {
        prompt: prompt_text.unwrap_or_default(),
        branch_name: rpc_branch.clone(),
        background: if setup.background { Some(true) } else { None },
    })?;

    match resp {
        RpcResponse::Ok => {
            let display_name = rpc_branch.as_deref().unwrap_or("(auto-named)");
            println!("✓ Spawned agent: {}", display_name);
            Ok(())
        }
        RpcResponse::Error { message } => {
            bail!("Host failed to spawn agent: {}", message)
        }
        other => bail!("Unexpected RPC response: {:?}", other),
    }
}

#[cfg(test)]
mod agent_validation_tests {
    use super::*;

    fn config(agent: &str) -> config::Config {
        config::Config {
            agent: Some(agent.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn rejects_missing_agent() {
        let error =
            validate_agent_executable(&config("workmux-nonexistent-agent-938472")).unwrap_err();
        assert!(error.to_string().contains("Agent executable"));
    }

    #[test]
    fn checks_absolute_executable_paths() {
        assert!(validate_agent_executable(&config("/bin/sh")).is_ok());
        assert!(validate_agent_executable(&config("/nonexistent/workmux-agent")).is_err());
    }

    #[test]
    fn preserves_shell_commands_and_worktree_relative_paths() {
        for command in [
            "./agent",
            "agent --flag",
            "AGENT_MODE=test agent",
            "$HOME/bin/agent",
        ] {
            assert!(validate_agent_executable(&config(command)).is_ok());
        }
    }

    #[test]
    fn skips_sandbox_agents() {
        let mut config = config("workmux-nonexistent-agent-938472");
        config.sandbox.enabled = Some(true);
        assert!(validate_agent_executable(&config).is_ok());
    }
}

#[cfg(test)]
mod change_transfer_tests {
    use super::*;
    use crate::test_support::{init_repo, run_git};

    #[test]
    fn worktrees_inside_the_repository_are_not_unmoved_changes() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let repo = repo.canonicalize().unwrap();
        let base = repo.join(".worktrees");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "foo",
                base.join("foo").to_str().unwrap(),
            ],
        );

        assert!(!source_has_unmoved_changes(&repo, &base).unwrap());

        std::fs::write(repo.join("left.txt"), "left\n").unwrap();
        assert!(source_has_unmoved_changes(&repo, &base).unwrap());
        std::fs::remove_file(repo.join("left.txt")).unwrap();

        std::fs::write(repo.join("README.md"), "changed\n").unwrap();
        assert!(source_has_unmoved_changes(&repo, &base).unwrap());
        run_git(&repo, &["checkout", "--", "README.md"]);

        let sub = repo.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("kept.txt"), "kept\n").unwrap();
        run_git(&repo, &["add", "sub/kept.txt"]);
        run_git(&repo, &["commit", "-qm", "sub"]);
        std::fs::write(repo.join("left.txt"), "left\n").unwrap();
        assert!(source_has_unmoved_changes(&sub, &base).unwrap());
    }
}
