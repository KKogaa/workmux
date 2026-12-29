pub mod agent;
pub mod conversation;
pub mod handle;
pub mod handshake;
pub mod kitty;
pub mod rex;
mod submit;
pub mod tmux;
pub mod types;
pub mod util;
pub mod wezterm;
pub mod zellij;

use anyhow::{Context, Result, anyhow};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub use handle::MuxHandle;
pub use handshake::PaneHandshake;
pub use tmux::TmuxBackend;
pub use types::*;

use crate::bot_start::BotOwner;
use crate::config::{Config, PaneConfig, SplitDirection, WindowPlacement};
use crate::state::OrchestratorStateMeta;

pub const STATUS_TARGET_BACKEND_ENV: &str = "WORKMUX_STATUS_BACKEND";
pub const STATUS_TARGET_INSTANCE_ENV: &str = "WORKMUX_STATUS_INSTANCE";
pub const STATUS_TARGET_PANE_ENV: &str = "WORKMUX_STATUS_PANE_ID";
pub const RUN_ID_ENV: &str = "WORKMUX_RUN_ID";
pub const HANDLE_ENV: &str = "WORKMUX_HANDLE";

fn command_with_agent_env(command: &str, vars: &[(&str, String)]) -> String {
    let assignments: String = vars
        .iter()
        .map(|(key, value)| format!("{key}={} ", agent::shell_quote(value)))
        .collect();
    match command.strip_prefix(' ') {
        Some(rest) => format!(" {assignments}{rest}"),
        None => format!("{assignments}{command}"),
    }
}

fn export_path_prefix(dir: &Path) -> String {
    format!(
        "export PATH={}:\"$PATH\"",
        agent::shell_quote(&dir.to_string_lossy())
    )
}

fn command_with_status_target(
    command: &str,
    backend: &str,
    instance: &str,
    pane_id: &str,
) -> String {
    format!(
        "env {}={} {}={} {}={} {}",
        STATUS_TARGET_BACKEND_ENV,
        agent::shell_quote(backend),
        STATUS_TARGET_INSTANCE_ENV,
        agent::shell_quote(instance),
        STATUS_TARGET_PANE_ENV,
        agent::shell_quote(pane_id),
        command
    )
}

fn adoption_targets(
    records: Vec<WindowOwnershipRecord>,
    expected_full_name: &str,
    parent_session: Option<&str>,
    worktree_path: &Path,
) -> Vec<OwnedWindowTarget> {
    let canonical_worktree = crate::util::canon_or_self(worktree_path);
    let duplicate_prefix = format!("{expected_full_name}-");
    let mut candidates: HashMap<String, OwnedWindowTarget> = HashMap::new();

    for record in records {
        if record.token.is_some()
            || parent_session.is_some_and(|parent| record.session_name != parent)
        {
            continue;
        }

        let name_matches = record.window_name == expected_full_name
            || record
                .window_name
                .strip_prefix(&duplicate_prefix)
                .is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
                });
        if !name_matches {
            continue;
        }

        let pane_path = crate::util::canon_or_self(&record.pane_path);
        if pane_path != canonical_worktree && !pane_path.starts_with(&canonical_worktree) {
            continue;
        }

        let is_primary = record.window_name == expected_full_name;
        candidates
            .entry(record.window_id.clone())
            .or_insert_with(|| OwnedWindowTarget {
                target: WindowTarget::with_id(
                    record.window_name,
                    Some(record.session_name),
                    record.window_id,
                ),
                is_primary,
            });
    }

    let mut names = HashMap::<String, String>::new();
    for (window_id, candidate) in &candidates {
        if names
            .insert(candidate.target.full_name.clone(), window_id.clone())
            .is_some_and(|existing_id| existing_id != *window_id)
        {
            return Vec::new();
        }
    }

    let mut candidates: Vec<_> = candidates.into_values().collect();
    candidates.sort_by(|a, b| {
        a.target
            .full_name
            .cmp(&b.target.full_name)
            .then_with(|| a.target.window_id.cmp(&b.target.window_id))
    });
    candidates
}

pub trait Multiplexer: Send + Sync {
    fn name(&self) -> &'static str;

    fn is_running(&self) -> Result<bool>;

    fn current_window_id(&self) -> Result<Option<String>> {
        Ok(None)
    }

    fn rightmost_window_id(&self) -> Result<Option<String>> {
        Ok(None)
    }

    fn resolve_window_placement_target(
        &self,
        placement: WindowPlacement,
    ) -> Result<Option<String>> {
        match placement {
            WindowPlacement::AfterCurrent => self.current_window_id(),
            WindowPlacement::Rightmost => self.rightmost_window_id(),
        }
    }

    fn current_session_id(&self) -> Result<Option<String>> {
        Ok(None)
    }

    fn shell_close_window_by_id_guard_cmd(&self, id: &str) -> Result<String> {
        let _ = id;
        Err(anyhow!(
            "Closing windows by stable ID is not supported by the {} backend",
            self.name()
        ))
    }

    fn shell_close_session_by_id_guard_cmd(
        &self,
        id: &str,
        preferred_session: Option<&str>,
    ) -> Result<String> {
        let _ = (id, preferred_session);
        Err(anyhow!(
            "Closing sessions by stable ID is not supported by the {} backend",
            self.name()
        ))
    }

    fn current_pane_id(&self) -> Option<String>;

    fn active_pane_id(&self) -> Option<String>;

    fn get_client_active_pane_path(&self) -> Result<PathBuf>;

    fn client_active_pane_path_from(
        &self,
        _live_panes: &std::collections::HashMap<String, LivePaneInfo>,
    ) -> Result<PathBuf> {
        self.get_client_active_pane_path()
    }

    fn create_window(&self, params: CreateWindowParams) -> Result<String>;

    fn create_session(&self, params: CreateSessionParams) -> Result<String>;

    fn create_window_in_session(&self, params: CreateWindowInSessionParams) -> Result<String> {
        let _ = params;
        Err(anyhow!(
            "Multi-window sessions are not supported by the {} backend",
            self.name()
        ))
    }

    fn supports_window_ownership(&self) -> bool {
        false
    }

    fn set_window_ownership(&self, pane_id: &str, token: &str, is_primary: bool) -> Result<()> {
        let _ = (pane_id, token, is_primary);
        Ok(())
    }

    fn set_window_label(&self, pane_id: &str, label: &str) -> Result<()> {
        let _ = (pane_id, label);
        Ok(())
    }

    fn pane_label(&self, pane_id: &str) -> Option<String> {
        let _ = pane_id;
        None
    }

    fn set_pane_title(&self, pane_id: &str, title: &str) -> Result<()> {
        let _ = (pane_id, title);
        Ok(())
    }

    fn set_pane_agent_name(&self, pane_id: &str, name: &str) -> Result<()> {
        let _ = (pane_id, name);
        Ok(())
    }

    fn agent_names(&self) -> HashMap<String, String> {
        HashMap::new()
    }

    fn set_window_role(&self, pane_id: &str, role: &str) -> Result<()> {
        let _ = (pane_id, role);
        Ok(())
    }

    fn pane_role(&self, pane_id: &str) -> Option<String> {
        let _ = pane_id;
        None
    }

    fn set_window_model(&self, pane_id: &str, model: &str) -> Result<()> {
        let _ = (pane_id, model);
        Ok(())
    }

    fn pane_model(&self, pane_id: &str) -> Option<String> {
        let _ = pane_id;
        None
    }

    fn set_window_orchestrator_id(&self, pane_id: &str, id: &str) -> Result<()> {
        let _ = (pane_id, id);
        Ok(())
    }

    fn pane_orchestrator_id(&self, pane_id: &str) -> Option<String> {
        let _ = pane_id;
        None
    }

    fn set_window_orchestrator_meta(
        &self,
        pane_id: &str,
        meta: &OrchestratorStateMeta,
    ) -> Result<()> {
        let _ = (pane_id, meta);
        Ok(())
    }

    fn pane_orchestrator_meta(&self, pane_id: &str) -> Option<OrchestratorStateMeta> {
        let _ = pane_id;
        None
    }

    fn set_window_foreman_loop(&self, pane_id: &str, loop_id: &str) -> Result<()> {
        let _ = (pane_id, loop_id);
        Ok(())
    }

    fn pane_foreman_loop(&self, pane_id: &str) -> Option<String> {
        let _ = pane_id;
        None
    }

    fn orchestrator_window_ids(&self) -> HashMap<String, String> {
        HashMap::new()
    }

    fn set_window_parent(&self, pane_id: &str, parent: &OrchestratorRef) -> Result<()> {
        let _ = (pane_id, parent);
        Ok(())
    }

    fn pane_parent(&self, pane_id: &str) -> Option<OrchestratorRef> {
        let _ = pane_id;
        None
    }

    fn set_window_bot_owner(&self, pane_id: &str, owner: &BotOwner) -> Result<()> {
        let _ = (pane_id, owner);
        anyhow::bail!("Bot work is not supported on {}", self.name())
    }

    fn bot_owned_panes(&self) -> Result<Vec<BotPane>> {
        Ok(Vec::new())
    }

    fn set_pane_codemaxxing(&self, pane_id: &str, enabled: bool) -> Result<()> {
        let _ = (pane_id, enabled);
        Ok(())
    }

    fn pane_codemaxxing(&self, pane_id: &str) -> bool {
        let _ = pane_id;
        false
    }

    fn set_orchestrator_codemaxxing(&self, pane_id: &str, enabled: bool) -> Result<()> {
        let _ = (pane_id, enabled);
        anyhow::bail!(
            "Orchestrator codemaxxing is not supported on {}",
            self.name()
        )
    }

    fn codemaxxing_orchestrator_ids(&self) -> HashSet<String> {
        HashSet::new()
    }

    fn set_pane_chat(&self, pane_id: &str, session_id: Option<&str>) -> Result<()> {
        let _ = (pane_id, session_id);
        anyhow::bail!("The chat is not supported on {}", self.name())
    }

    fn resize_window(&self, pane_id: &str, cols: u16, rows: u16) -> Result<()> {
        let _ = (pane_id, cols, rows);
        Ok(())
    }

    fn chat_pane(&self) -> Result<Option<ChatPane>> {
        Ok(None)
    }

    fn set_pane_bot_chat(
        &self,
        pane_id: &str,
        bot_id: &str,
        session_id: Option<&str>,
    ) -> Result<()> {
        let _ = (pane_id, bot_id, session_id);
        anyhow::bail!("Bot chats are not supported on {}", self.name())
    }

    fn bot_chat_panes(&self) -> Result<HashMap<String, ChatPane>> {
        Ok(HashMap::new())
    }

    /// Someone attached to the multiplexer can see this pane now.
    fn pane_is_on_display(&self, pane_id: &str) -> bool {
        let _ = pane_id;
        true
    }

    fn pane_is_chat(&self, pane_id: &str) -> bool {
        let _ = pane_id;
        false
    }

    fn pane_has_workmux_token(&self, pane_id: &str) -> bool {
        let _ = pane_id;
        false
    }

    fn pane_window_owned(&self, pane_id: &str) -> bool {
        let _ = pane_id;
        true
    }

    fn owned_window_targets(&self, token: &str) -> Result<Vec<OwnedWindowTarget>> {
        let _ = token;
        Ok(Vec::new())
    }

    fn owned_window_tokens(&self) -> Result<HashSet<String>> {
        Ok(HashSet::new())
    }

    fn window_ownership_records(&self) -> Result<Vec<WindowOwnershipRecord>> {
        Ok(Vec::new())
    }

    fn resolve_owned_window_targets(
        &self,
        token: &str,
        expected_full_name: &str,
        parent_session: Option<&str>,
        worktree_path: &Path,
    ) -> Result<Vec<OwnedWindowTarget>> {
        let owned = self.owned_window_targets(token)?;
        if !owned.is_empty() {
            return Ok(owned);
        }

        let adopted = adoption_targets(
            self.window_ownership_records()?,
            expected_full_name,
            parent_session,
            worktree_path,
        );
        for window in &adopted {
            let window_id = window
                .target
                .window_id
                .as_deref()
                .expect("adopted windows have stable IDs");
            self.set_window_ownership(window_id, token, window.is_primary)?;
        }
        Ok(adopted)
    }

    fn switch_to_session(&self, prefix: &str, name: &str) -> Result<()>;

    fn session_exists(&self, _full_name: &str) -> Result<bool> {
        Ok(false)
    }

    fn kill_session(&self, _full_name: &str) -> Result<()> {
        Ok(())
    }

    fn kill_session_to(&self, full_name: &str, destination: Option<&str>) -> Result<()> {
        let _ = destination;
        self.kill_session(full_name)
    }

    fn kill_window(&self, full_name: &str) -> Result<()>;

    fn kill_window_target(&self, target: &WindowTarget) -> Result<()> {
        self.kill_window(&target.full_name)
    }

    fn rename_window(&self, old_full_name: &str, new_full_name: &str) -> Result<()> {
        let _ = (old_full_name, new_full_name);
        Err(anyhow!(
            "Renaming windows is not supported by the {} backend",
            self.name()
        ))
    }

    fn rename_window_at_pane(&self, pane_id: &str, new_name: &str) -> Result<()> {
        let _ = (pane_id, new_name);
        Err(anyhow!(
            "Renaming windows by pane is not supported by the {} backend",
            self.name()
        ))
    }

    fn rename_session(&self, old_full_name: &str, new_full_name: &str) -> Result<()> {
        let _ = (old_full_name, new_full_name);
        Err(anyhow!(
            "Renaming sessions is not supported by the {} backend",
            self.name()
        ))
    }

    fn schedule_window_close(&self, full_name: &str, delay: Duration) -> Result<()>;

    fn schedule_window_target_close(&self, target: &WindowTarget, delay: Duration) -> Result<()> {
        self.schedule_window_close(&target.full_name, delay)
    }

    fn supports_session_mode(&self) -> bool {
        false
    }

    fn session_close_handles_navigation(&self) -> bool {
        false
    }

    fn schedule_session_close(&self, full_name: &str, delay: Duration) -> Result<()>;

    fn schedule_session_close_to(
        &self,
        full_name: &str,
        destination: Option<&str>,
        delay: Duration,
    ) -> Result<()> {
        let _ = destination;
        self.schedule_session_close(full_name, delay)
    }

    fn run_deferred_script(&self, script: &str) -> Result<()>;

    fn shell_select_window_cmd(&self, full_name: &str) -> Result<String>;

    fn shell_kill_window_cmd(&self, full_name: &str) -> Result<String>;

    fn shell_kill_window_target_cmd(&self, target: &WindowTarget) -> Result<String> {
        self.shell_kill_window_cmd(&target.full_name)
    }

    fn shell_switch_session_cmd(&self, full_name: &str) -> Result<String>;

    fn shell_kill_session_cmd(&self, full_name: &str) -> Result<String>;

    fn shell_switch_to_last_session_cmd(&self) -> Result<String> {
        Err(anyhow!(
            "shell_switch_to_last_session_cmd not supported by {} backend",
            self.name()
        ))
    }

    fn select_window(&self, prefix: &str, name: &str) -> Result<()>;

    fn select_window_target(&self, target: &WindowTarget) -> Result<()> {
        let _ = target;
        Err(anyhow!(
            "Selecting parent-qualified windows is not supported by the {} backend",
            self.name()
        ))
    }

    fn window_exists(&self, prefix: &str, name: &str) -> Result<bool> {
        let full_name = util::prefixed(prefix, name);
        self.window_exists_by_full_name(&full_name)
    }

    fn window_exists_by_full_name(&self, full_name: &str) -> Result<bool> {
        let names = self.get_all_window_names()?;
        Ok(names.contains(full_name))
    }

    fn window_target_exists(&self, target: &WindowTarget) -> Result<bool> {
        self.window_exists_by_full_name(&target.full_name)
    }

    fn current_window_name(&self) -> Result<Option<String>>;

    fn get_all_window_names(&self) -> Result<HashSet<String>>;

    fn get_window_names_in_session(&self, session_name: &str) -> Result<HashSet<String>> {
        let _ = session_name;
        self.get_all_window_names()
    }

    fn get_all_windows_with_sessions(&self) -> Result<HashSet<(String, String)>> {
        let session = self.current_session().unwrap_or_default();
        Ok(self
            .get_all_window_names()?
            .into_iter()
            .map(|window| (window, session.clone()))
            .collect())
    }

    fn get_all_session_names(&self) -> Result<HashSet<String>> {
        Ok(HashSet::new())
    }

    fn filter_active_windows(&self, windows: &[String]) -> Result<Vec<String>> {
        let all_current = self.get_all_window_names()?;

        Ok(windows
            .iter()
            .filter(|w| all_current.contains(*w))
            .cloned()
            .collect())
    }

    fn wait_until_windows_closed(&self, full_window_names: &[String]) -> Result<()> {
        if full_window_names.is_empty() {
            return Ok(());
        }

        let targets: HashSet<String> = full_window_names.iter().cloned().collect();

        if targets.len() == 1 {
            println!("Waiting for window '{}' to close...", full_window_names[0]);
        } else {
            println!("Waiting for {} windows to close...", targets.len());
        }

        loop {
            if !self.is_running()? {
                return Ok(());
            }

            let current_windows = self.get_all_window_names()?;

            let any_exists = targets
                .iter()
                .any(|target| current_windows.contains(target));

            if !any_exists {
                return Ok(());
            }

            thread::sleep(Duration::from_millis(500));
        }
    }

    fn wait_until_session_closed(&self, full_session_name: &str) -> Result<()>;

    fn select_pane(&self, pane_id: &str) -> Result<()>;

    fn zoom_pane(&self, _pane_id: &str) -> Result<()> {
        Ok(())
    }

    fn switch_to_pane(&self, pane_id: &str, window_hint: Option<&str>) -> Result<()>;

    fn kill_pane(&self, pane_id: &str) -> Result<()>;

    fn respawn_pane(&self, pane_id: &str, cwd: &Path, cmd: Option<&str>) -> Result<String>;

    fn respawn_pane_with_env(
        &self,
        pane_id: &str,
        cwd: &Path,
        cmd: Option<&str>,
        _env: &[(&str, &str)],
    ) -> Result<String> {
        self.respawn_pane(pane_id, cwd, cmd)
    }

    fn set_pane_name(&self, _pane_id: &str, _name: &str) -> Result<()> {
        Ok(())
    }

    fn capture_pane(&self, pane_id: &str, lines: u16) -> Option<String>;

    fn capture_pane_joined(&self, pane_id: &str, lines: u16) -> Option<String> {
        self.capture_pane(pane_id, lines)
    }

    fn capture_pane_at(&self, pane_id: &str, _info: &LivePaneInfo, lines: u16) -> Option<String> {
        self.capture_pane(pane_id, lines)
    }

    fn supports_preview(&self) -> bool {
        true
    }

    fn pane_screen_mode(&self, _pane_id: &str) -> PaneScreenMode {
        PaneScreenMode::default()
    }

    fn send_text_fragment(&self, pane_id: &str, text: &str) -> Result<()>;

    fn send_enter(&self, pane_id: &str) -> Result<()>;

    fn send_keys(&self, pane_id: &str, command: &str) -> Result<()> {
        self.send_text_fragment(pane_id, command)?;
        self.send_enter(pane_id)
    }

    fn requires_focus_for_input(&self) -> bool {
        false
    }

    fn send_keys_to_agent(&self, pane_id: &str, command: &str, agent: Option<&str>) -> Result<()> {
        let profile = agent::resolve_profile(agent);
        if profile.needs_bang_delay() && command.starts_with('!') {
            self.type_bang_command(pane_id, command)?;
            self.send_enter(pane_id)
        } else if profile.uses_bracketed_paste_for_input() {
            self.paste_and_submit(pane_id, command)
        } else {
            self.send_keys(pane_id, command)
        }
    }

    fn type_bang_command(&self, pane_id: &str, command: &str) -> Result<()> {
        self.send_text_fragment(pane_id, "!")?;
        thread::sleep(Duration::from_millis(50));
        self.send_text_fragment(pane_id, &command[1..])
    }

    fn send_prompt_to_agent(&self, pane_id: &str, prompt: &str, agent: Option<&str>) -> Result<()> {
        let profile = agent::resolve_profile(agent);
        if profile.uses_bracketed_paste_for_input() {
            self.paste_and_submit(pane_id, prompt)
        } else if prompt.contains('\n') {
            self.paste_multiline(pane_id, prompt)
        } else {
            self.send_keys_to_agent(pane_id, prompt, agent)
        }
    }

    fn send_key(&self, pane_id: &str, key: &str) -> Result<()>;

    fn paste_text(&self, pane_id: &str, content: &str) -> Result<()>;

    fn paste_and_submit(&self, pane_id: &str, content: &str) -> Result<()> {
        self.paste_text(pane_id, content)?;
        self.send_enter(pane_id)
    }

    fn paste_multiline(&self, pane_id: &str, content: &str) -> Result<()> {
        self.paste_text(pane_id, content)?;
        thread::sleep(Duration::from_millis(100));
        self.send_enter(pane_id)
    }

    fn clear_pane(&self, _pane_id: &str) -> Result<()> {
        Ok(())
    }

    fn default_shell_fallback(&self) -> &'static str {
        "/bin/bash"
    }

    fn get_default_shell(&self) -> Result<String> {
        util::default_shell(self.default_shell_fallback())
    }

    fn create_handshake(&self) -> Result<Box<dyn PaneHandshake>> {
        util::unix_pipe_handshake()
    }

    fn set_status(&self, pane_id: &str, icon: &str, auto_clear_on_focus: bool) -> Result<()>;

    fn clear_status(&self, pane_id: &str) -> Result<()>;

    fn ensure_status_format(&self, pane_id: &str) -> Result<()>;

    fn split_pane(
        &self,
        target_pane_id: &str,
        direction: &SplitDirection,
        cwd: &Path,
        size: Option<u16>,
        percentage: Option<u8>,
        command: Option<&str>,
    ) -> Result<String>;

    #[allow(clippy::too_many_arguments)]
    fn split_pane_with_env(
        &self,
        target_pane_id: &str,
        direction: &SplitDirection,
        cwd: &Path,
        size: Option<u16>,
        percentage: Option<u8>,
        command: Option<&str>,
        _env: &[(&str, &str)],
    ) -> Result<String> {
        self.split_pane(target_pane_id, direction, cwd, size, percentage, command)
    }

    fn setup_panes(
        &self,
        initial_pane_id: &str,
        panes: &[PaneConfig],
        working_dir: &Path,
        options: PaneSetupOptions<'_>,
        config: &Config,
        task_agent: Option<&str>,
    ) -> Result<PaneSetupResult> {
        if panes.is_empty() {
            return Ok(PaneSetupResult {
                focus_pane_id: initial_pane_id.to_string(),
                zoom_pane_id: None,
            });
        }

        let mut focus_pane_id: Option<String> = None;
        let mut zoom_pane_id: Option<String> = None;
        let mut pane_ids: Vec<String> = vec![initial_pane_id.to_string()];
        let shell = self.get_default_shell()?;
        let gh_token = crate::github_identity::resolve_gh_token(config, working_dir);
        let pane_env: Vec<(&str, &str)> = gh_token
            .as_deref()
            .map(|token| vec![(crate::github_identity::GH_TOKEN_ENV, token)])
            .unwrap_or_default();
        let keep_env: &[&str] = if gh_token.is_some() {
            &[crate::github_identity::GH_TOKEN_ENV]
        } else {
            &[]
        };

        for (i, pane_config) in panes.iter().enumerate() {
            let is_first = i == 0;

            if !is_first && pane_config.split.is_none() {
                continue;
            }

            let adjusted_command = util::resolve_pane_command_with_config(
                pane_config.command.as_deref(),
                options.run_commands,
                options.prompt_file_path,
                working_dir,
                config,
                task_agent,
                &shell,
            );

            let has_command = adjusted_command.is_some();
            let pane_id = if let Some(mut resolved) = adjusted_command {
                let is_agent_pane = resolved.selected_agent.is_some();

                let handshake = self.create_handshake()?;
                let script = handshake.script_content(&shell);

                let spawned_id = if is_first {
                    self.respawn_pane_with_env(&pane_ids[0], working_dir, Some(&script), &pane_env)?
                } else {
                    let direction = pane_config.split.as_ref().unwrap();
                    let target_idx = pane_config.target.unwrap_or(pane_ids.len() - 1);
                    let target = pane_ids
                        .get(target_idx)
                        .ok_or_else(|| anyhow!("Invalid target pane index: {}", target_idx))?;
                    self.split_pane_with_env(
                        target,
                        direction,
                        working_dir,
                        pane_config.size,
                        pane_config.percentage,
                        Some(&script),
                        &pane_env,
                    )?
                };

                handshake.wait()?;

                if let Some(selected_agent) = resolved.selected_agent.as_mut() {
                    match &options.resume_mode {
                        crate::multiplexer::types::ResumeMode::Continue => {
                            let profile = selected_agent.profile;
                            if let Some(flag) = profile.continue_flag() {
                                selected_agent.command.append_args_fragment(flag);
                            } else {
                                tracing::warn!(
                                    agent = profile.name(),
                                    "agent does not support --continue, flag ignored"
                                );
                            }
                        }
                        crate::multiplexer::types::ResumeMode::ForkSession(session_id) => {
                            let agent_name = selected_agent.kind();
                            if let Some(forker) =
                                crate::multiplexer::conversation::resolve_forker(agent_name)
                            {
                                let resume_args = forker.resume_args(session_id, working_dir);
                                selected_agent.command.args.extend(resume_args);
                            } else {
                                tracing::warn!(
                                    agent = agent_name,
                                    "agent does not support forking, resume flag ignored"
                                );
                            }
                        }
                        crate::multiplexer::types::ResumeMode::None => {}
                    }
                }

                if let Some(selected_agent) = resolved.selected_agent.as_mut() {
                    selected_agent.add_launch_flags();
                }

                let mut launched_codemaxxing = false;
                if options.codemaxxing
                    && let Some(selected_agent) = resolved.selected_agent.as_mut()
                {
                    if selected_agent.add_skip_permissions_flag() {
                        launched_codemaxxing = true;
                    } else {
                        tracing::warn!(
                            agent = selected_agent.kind(),
                            "codemaxxing enabled but agent has no skip-permissions flag"
                        );
                        if !crossterm::terminal::is_raw_mode_enabled().unwrap_or(false) {
                            eprintln!(
                                "Warning: codemaxxing is enabled, but agent '{}' has no skip-permissions flag; launching unchanged",
                                selected_agent.kind()
                            );
                        }
                    }
                }

                let agent_env: &[(&str, String)] = if is_agent_pane {
                    &options.agent_env
                } else {
                    &[]
                };

                let final_command = if config.sandbox.is_enabled() {
                    let should_wrap = match config.sandbox.target() {
                        crate::config::SandboxTarget::All => true,
                        crate::config::SandboxTarget::Agent => is_agent_pane,
                    };
                    if should_wrap {
                        crate::sandbox::notice::show_once();

                        let wt_root = options.worktree_root.unwrap_or(working_dir);

                        let command_to_wrap =
                            if let Some(selected_agent) = resolved.selected_agent.as_mut() {
                                selected_agent.add_sandbox_flags();
                                command_with_agent_env(&resolved.render_command(), agent_env)
                            } else {
                                resolved.command.clone()
                            };

                        let wrap_result = match config.sandbox.backend() {
                            crate::config::SandboxBackend::Container => {
                                crate::sandbox::wrap_for_container(
                                    &command_to_wrap,
                                    options.sandbox_supervisor,
                                    wt_root,
                                    working_dir,
                                )
                            }
                            crate::config::SandboxBackend::Lima => {
                                let vm_name = options.lima_vm_name.ok_or_else(|| {
                                    anyhow!(
                                        "Lima VM name missing despite sandbox wrap request. \
                                         This is a bug in workmux."
                                    )
                                })?;
                                crate::sandbox::wrap_for_lima(
                                    &command_to_wrap,
                                    config,
                                    vm_name,
                                    working_dir,
                                )
                            }
                        };

                        match wrap_result {
                            Ok(wrapped) => wrapped,
                            Err(e) => {
                                return Err(anyhow!(
                                    "Sandbox is enabled but failed to wrap command: {}. \
                                     To disable sandbox, set 'sandbox.enabled: false' in config.",
                                    e
                                ));
                            }
                        }
                    } else {
                        command_with_agent_env(&resolved.render_command(), agent_env)
                    }
                } else {
                    command_with_agent_env(&resolved.render_command(), agent_env)
                };

                let final_command = match options.path_prefix {
                    Some(dir) => format!("{}; {final_command}", export_path_prefix(dir)),
                    None => final_command,
                };

                let final_command = if options.sandbox_supervisor.is_some() {
                    format!(" printf '\\033[H\\033[2J\\033[3J'; {final_command}")
                } else {
                    final_command
                };

                let final_command = if is_agent_pane && self.name() == "zellij" {
                    command_with_status_target(
                        &final_command,
                        self.name(),
                        &self.instance_id(),
                        &spawned_id,
                    )
                } else {
                    final_command
                };

                let final_command = if options.codemaxxing {
                    crate::codemaxxing_env::wrap_command_keeping(
                        &final_command,
                        config,
                        &shell,
                        keep_env,
                    )?
                } else {
                    final_command
                };

                if launched_codemaxxing
                    && let Err(err) = self.set_pane_codemaxxing(&spawned_id, true)
                {
                    tracing::warn!(
                        pane = %spawned_id,
                        %err,
                        "failed to record codemaxxing pane option"
                    );
                }

                let _ = self.clear_pane(&spawned_id);
                self.send_keys(&spawned_id, &final_command)?;

                if is_agent_pane
                    && let Some(title) = options.initial_title
                    && let Err(err) = self.set_pane_title(&spawned_id, title)
                {
                    tracing::warn!(pane = %spawned_id, %err, "failed to set pane title");
                }

                if resolved.prompt_injected
                    && resolved
                        .selected_agent
                        .as_ref()
                        .is_some_and(|agent| agent.profile.needs_auto_status())
                {
                    let icon = config.status_icons.working();
                    if config.status_format.unwrap_or(true) {
                        let _ = self.ensure_status_format(&spawned_id);
                    }
                    let _ = self.set_status(&spawned_id, icon, false);
                }

                spawned_id
            } else if is_first {
                if !pane_env.is_empty() {
                    let handshake = self.create_handshake()?;
                    let script = handshake.script_content(&shell);
                    let spawned_id = self.respawn_pane_with_env(
                        &pane_ids[0],
                        working_dir,
                        Some(&script),
                        &pane_env,
                    )?;
                    handshake.wait()?;
                    spawned_id
                } else {
                    pane_ids[0].clone()
                }
            } else {
                let direction = pane_config.split.as_ref().unwrap();
                let target_idx = pane_config.target.unwrap_or(pane_ids.len() - 1);
                let target = pane_ids
                    .get(target_idx)
                    .ok_or_else(|| anyhow!("Invalid target pane index: {}", target_idx))?;
                if !pane_env.is_empty() {
                    let handshake = self.create_handshake()?;
                    let script = handshake.script_content(&shell);
                    let spawned_id = self.split_pane_with_env(
                        target,
                        direction,
                        working_dir,
                        pane_config.size,
                        pane_config.percentage,
                        Some(&script),
                        &pane_env,
                    )?;
                    handshake.wait()?;
                    spawned_id
                } else {
                    self.split_pane(
                        target,
                        direction,
                        working_dir,
                        pane_config.size,
                        pane_config.percentage,
                        None,
                    )?
                }
            };

            if !has_command {
                if let Some(dir) = options.path_prefix {
                    let base_cmd = format!(
                        " {}; printf '\\033[H\\033[2J\\033[3J'",
                        export_path_prefix(dir)
                    );
                    let cmd = if options.codemaxxing {
                        crate::codemaxxing_env::wrap_command_keeping(
                            &base_cmd, config, &shell, keep_env,
                        )?
                    } else {
                        base_cmd
                    };
                    self.send_keys(&pane_id, &cmd)?;
                } else if options.codemaxxing
                    && let Some(cmd) = crate::codemaxxing_env::bare_pane_scrub_command_keeping(
                        config, &shell, keep_env,
                    )?
                {
                    self.send_keys(&pane_id, &cmd)?;
                }
            }

            if is_first {
                pane_ids[0] = pane_id.clone();
            } else {
                pane_ids.push(pane_id.clone());
            }

            if let Some(name) = pane_config.name.as_deref() {
                self.set_pane_name(&pane_id, name)
                    .with_context(|| format!("Failed to set pane name '{}'", name))?;
            }

            if pane_config.zoom || pane_config.focus {
                focus_pane_id = Some(pane_id.clone());
            }

            if pane_config.zoom {
                zoom_pane_id = Some(pane_id);
            }
        }

        Ok(PaneSetupResult {
            focus_pane_id: focus_pane_id.unwrap_or_else(|| pane_ids[0].clone()),
            zoom_pane_id,
        })
    }

    #[allow(dead_code)]
    fn current_session(&self) -> Option<String> {
        None
    }

    fn client_session(&self) -> Option<String> {
        self.current_session()
    }

    fn client_session_from(
        &self,
        _live_panes: &std::collections::HashMap<String, LivePaneInfo>,
    ) -> Option<String> {
        self.client_session()
    }

    #[allow(dead_code)]
    fn get_all_window_names_all_sessions(&self) -> Result<HashSet<String>> {
        self.get_all_window_names()
    }

    fn instance_id(&self) -> String;

    fn resolve_instance_id(&self) -> Result<String> {
        Ok(self.instance_id())
    }

    fn get_live_pane_info(&self, pane_id: &str) -> Result<Option<LivePaneInfo>>;

    fn get_live_pane_snapshot(&self, pane_id: &str) -> Result<Option<LivePaneSnapshot>> {
        let Some(pane) = self.get_live_pane_info(pane_id)? else {
            return Ok(None);
        };
        Ok(Some(LivePaneSnapshot {
            pane,
            boot_id: self.server_boot_id().unwrap_or(None),
        }))
    }

    fn get_all_live_pane_info(&self) -> Result<std::collections::HashMap<String, LivePaneInfo>>;

    fn get_all_live_pane_info_strict(
        &self,
    ) -> Result<std::collections::HashMap<String, LivePaneInfo>> {
        self.get_all_live_pane_info()
    }

    fn get_all_live_pane_info_with_boot_id(
        &self,
        strict_server_identity: bool,
    ) -> Result<(
        std::collections::HashMap<String, LivePaneInfo>,
        Option<String>,
    )> {
        let live_panes = if strict_server_identity {
            self.get_all_live_pane_info_strict()?
        } else {
            self.get_all_live_pane_info()?
        };
        let boot_id = if strict_server_identity {
            self.server_boot_id()?
        } else {
            self.server_boot_id().unwrap_or(None)
        };
        Ok((live_panes, boot_id))
    }

    fn server_boot_id(&self) -> Result<Option<String>> {
        Ok(None)
    }

    fn validate_agent_alive(&self, state: &crate::state::AgentState) -> Result<bool> {
        let live_pane = self.get_live_pane_info(&state.pane_key.pane_id)?;

        match live_pane {
            None => Ok(false),
            Some(ref live) if live.pid.is_some_and(|pid| pid != state.pane_pid) => Ok(false),
            Some(ref live)
                if live
                    .current_command
                    .as_ref()
                    .is_some_and(|cmd| *cmd != state.command) =>
            {
                Ok(false)
            }
            Some(_) => Ok(true),
        }
    }
}

pub fn detect_backend() -> BackendType {
    if let Ok(val) = std::env::var("WORKMUX_BACKEND") {
        match val.parse() {
            Ok(bt) => return bt,
            Err(_) => {
                eprintln!(
                    "workmux: invalid WORKMUX_BACKEND={val:?}, expected {}",
                    BackendType::expected_names()
                );
            }
        }
    }

    detect_backend_from_environment()
}

pub fn detect_backend_strict() -> Result<BackendType> {
    if let Ok(value) = std::env::var("WORKMUX_BACKEND")
        && !value.trim().is_empty()
    {
        return value.parse().map_err(|_| {
            anyhow!(
                "invalid WORKMUX_BACKEND={value:?}, expected {}",
                BackendType::expected_names()
            )
        });
    }

    Ok(detect_backend_from_environment())
}

#[derive(Debug, Default, Clone, Copy)]
struct BackendSignals {
    tmux: bool,
    wezterm: bool,
    zellij: bool,
    kitty: bool,
    rex: bool,
}

fn detect_backend_from_environment() -> BackendType {
    resolve_backend(BackendSignals {
        tmux: std::env::var("TMUX").is_ok(),
        wezterm: std::env::var("WEZTERM_PANE").is_ok(),
        zellij: std::env::var("ZELLIJ").is_ok()
            || std::env::var("ZELLIJ_PANE_ID").is_ok()
            || std::env::var("ZELLIJ_SESSION_NAME").is_ok(),
        kitty: std::env::var("KITTY_WINDOW_ID").is_ok(),
        rex: rex::in_rex_terminal(),
    })
}

fn resolve_backend(signals: BackendSignals) -> BackendType {
    if signals.tmux {
        return BackendType::Tmux;
    }

    if signals.wezterm {
        return BackendType::WezTerm;
    }

    if signals.zellij {
        return BackendType::Zellij;
    }

    if signals.kitty {
        return BackendType::Kitty;
    }

    if signals.rex {
        return BackendType::Rex;
    }

    BackendType::Tmux
}

pub fn create_backend(backend_type: BackendType) -> Arc<dyn Multiplexer> {
    match backend_type {
        BackendType::Tmux => Arc::new(TmuxBackend::new()),
        BackendType::WezTerm => Arc::new(wezterm::WezTermBackend::new()),
        BackendType::Kitty => Arc::new(kitty::KittyBackend::new()),
        BackendType::Zellij => Arc::new(zellij::ZellijBackend::new()),
        BackendType::Rex => Arc::new(rex::RexBackend::new()),
    }
}

pub fn create_backend_for_instance(
    backend_type: BackendType,
    instance: &str,
) -> Arc<dyn Multiplexer> {
    match backend_type {
        BackendType::Tmux => Arc::new(TmuxBackend::for_socket(instance)),
        BackendType::Zellij => Arc::new(zellij::ZellijBackend::for_session(instance)),
        _ => create_backend(backend_type),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ownership_record(
        window_id: &str,
        window_name: &str,
        session_name: &str,
        token: Option<&str>,
        pane_path: &Path,
    ) -> WindowOwnershipRecord {
        WindowOwnershipRecord {
            window_id: window_id.to_string(),
            window_name: window_name.to_string(),
            session_name: session_name.to_string(),
            token: token.map(str::to_string),
            pane_path: pane_path.to_path_buf(),
        }
    }

    #[test]
    fn adoption_requires_an_untagged_name_and_worktree_path_match() {
        let temp = tempfile::tempdir().unwrap();
        let worktree = temp.path().join("worktree");
        let subdir = worktree.join("src");
        let other = temp.path().join("other");
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let records = vec![
            ownership_record("@1", "wm-work", "main", None, &subdir),
            ownership_record("@2", "wm-work-2", "main", None, &worktree),
            ownership_record("@3", "wm-work", "other", None, &worktree),
            ownership_record("@4", "wm-work", "main", None, &other),
            ownership_record("@5", "wm-work-3", "main", Some("another"), &worktree),
        ];

        let targets = adoption_targets(records, "wm-work", Some("main"), &worktree);

        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].target.window_id.as_deref(), Some("@1"));
        assert!(targets[0].is_primary);
        assert_eq!(targets[1].target.window_id.as_deref(), Some("@2"));
        assert!(!targets[1].is_primary);
    }

    #[test]
    fn adoption_rejects_indistinguishable_windows() {
        let temp = tempfile::tempdir().unwrap();
        let worktree = temp.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let records = vec![
            ownership_record("@1", "wm-work", "one", None, &worktree),
            ownership_record("@2", "wm-work", "two", None, &worktree),
        ];

        assert!(adoption_targets(records, "wm-work", None, &worktree).is_empty());
    }

    #[test]
    fn status_target_command_quotes_identity_values() {
        assert_eq!(
            command_with_status_target(
                "claude --continue",
                "zellij",
                "session with spaces",
                "terminal_7",
            ),
            "env WORKMUX_STATUS_BACKEND=zellij WORKMUX_STATUS_INSTANCE='session with spaces' \
             WORKMUX_STATUS_PANE_ID=terminal_7 claude --continue"
        );
    }

    #[test]
    fn no_env_defaults_to_tmux() {
        assert_eq!(
            resolve_backend(BackendSignals::default()),
            BackendType::Tmux
        );
    }

    #[test]
    fn tmux_only() {
        assert_eq!(
            resolve_backend(BackendSignals {
                tmux: true,
                ..Default::default()
            }),
            BackendType::Tmux
        );
    }

    #[test]
    fn wezterm_only() {
        assert_eq!(
            resolve_backend(BackendSignals {
                wezterm: true,
                ..Default::default()
            }),
            BackendType::WezTerm
        );
    }

    #[test]
    fn zellij_only() {
        assert_eq!(
            resolve_backend(BackendSignals {
                zellij: true,
                ..Default::default()
            }),
            BackendType::Zellij
        );
    }

    #[test]
    fn kitty_only() {
        assert_eq!(
            resolve_backend(BackendSignals {
                kitty: true,
                ..Default::default()
            }),
            BackendType::Kitty
        );
    }

    #[test]
    fn tmux_inside_kitty() {
        assert_eq!(
            resolve_backend(BackendSignals {
                tmux: true,
                kitty: true,
                ..Default::default()
            }),
            BackendType::Tmux
        );
    }

    #[test]
    fn tmux_inside_wezterm() {
        assert_eq!(
            resolve_backend(BackendSignals {
                tmux: true,
                wezterm: true,
                ..Default::default()
            }),
            BackendType::Tmux
        );
    }

    #[test]
    fn tmux_inside_zellij() {
        assert_eq!(
            resolve_backend(BackendSignals {
                tmux: true,
                zellij: true,
                ..Default::default()
            }),
            BackendType::Tmux
        );
    }

    #[test]
    fn wezterm_inside_kitty() {
        assert_eq!(
            resolve_backend(BackendSignals {
                wezterm: true,
                kitty: true,
                ..Default::default()
            }),
            BackendType::WezTerm
        );
    }

    #[test]
    fn zellij_inside_kitty() {
        assert_eq!(
            resolve_backend(BackendSignals {
                zellij: true,
                kitty: true,
                ..Default::default()
            }),
            BackendType::Zellij
        );
    }

    #[test]
    fn all_env_vars_set() {
        assert_eq!(
            resolve_backend(BackendSignals {
                tmux: true,
                wezterm: true,
                zellij: true,
                kitty: true,
                ..Default::default()
            }),
            BackendType::Tmux
        );
    }

    #[test]
    fn wezterm_inside_rex() {
        assert_eq!(
            resolve_backend(BackendSignals {
                wezterm: true,
                rex: true,
                ..Default::default()
            }),
            BackendType::WezTerm
        );
    }

    #[test]
    fn kitty_inside_rex() {
        assert_eq!(
            resolve_backend(BackendSignals {
                kitty: true,
                rex: true,
                ..Default::default()
            }),
            BackendType::Kitty
        );
    }

    #[test]
    fn rex_only() {
        assert_eq!(
            resolve_backend(BackendSignals {
                rex: true,
                ..Default::default()
            }),
            BackendType::Rex
        );
    }

    #[test]
    fn tmux_inside_rex() {
        assert_eq!(
            resolve_backend(BackendSignals {
                tmux: true,
                rex: true,
                ..Default::default()
            }),
            BackendType::Tmux
        );
    }

    #[test]
    fn zellij_inside_rex() {
        assert_eq!(
            resolve_backend(BackendSignals {
                zellij: true,
                rex: true,
                ..Default::default()
            }),
            BackendType::Zellij
        );
    }

    #[test]
    fn agent_env_prefixes_quoted_assignments_after_the_history_space() {
        let vars = [("A", "1".to_string()), ("B", "two words".to_string())];
        assert_eq!(command_with_agent_env("claude", &[]), "claude");
        assert_eq!(
            command_with_agent_env("claude", &vars),
            format!(
                "A={} B={} claude",
                agent::shell_quote("1"),
                agent::shell_quote("two words")
            )
        );
        assert_eq!(
            command_with_agent_env(" claude", &vars[..1]),
            format!(" A={} claude", agent::shell_quote("1"))
        );
    }
}
