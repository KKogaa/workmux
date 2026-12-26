use crate::config::AgentColumn;
use crate::config::Config;
use crate::config::DEFAULT_AGENT_COLUMNS;
use crate::config::DEFAULT_WORKTREE_COLUMNS;
use crate::config::DashboardConfig;
use crate::config::DashboardLayout;
use crate::config::InputExitKey;
use crate::config::WorktreeColumn;
use crate::config::testing::cfg;

#[test]
fn dashboard_input_exit_key_defaults_to_escape() {
    assert_eq!(
        Config::default().dashboard.input_exit_key(),
        InputExitKey::Escape
    );
}

#[test]
fn dashboard_input_exit_key_parses_and_round_trips() {
    for (value, expected) in [
        ("Esc", InputExitKey::Escape),
        ("esc", InputExitKey::Escape),
        ("Ctrl+q", InputExitKey::Ctrl('q')),
        ("CTRL+Z", InputExitKey::Ctrl('z')),
    ] {
        let config: Config =
            serde_yaml::from_str(&format!("dashboard:\n  input_exit_key: {value}\n")).unwrap();
        assert_eq!(config.dashboard.input_exit_key(), expected);
        let serialized = serde_yaml::to_string(&config.dashboard).unwrap();
        let round_trip: DashboardConfig = serde_yaml::from_str(&serialized).unwrap();
        assert_eq!(round_trip.input_exit_key(), expected);
    }
}

#[test]
fn dashboard_input_exit_key_rejects_invalid_values() {
    for value in ["", "q", "Ctrl+", "Ctrl+qq", "Ctrl+1", "Alt+q", "Ctrl+é"] {
        let error =
            serde_yaml::from_str::<Config>(&format!("dashboard:\n  input_exit_key: '{value}'\n"))
                .unwrap_err();
        assert!(error.to_string().contains("input_exit_key must be"));
    }
}

#[test]
fn dashboard_input_exit_key_inherits_and_overrides_global() {
    let global: Config = serde_yaml::from_str("dashboard:\n  input_exit_key: Ctrl+q\n").unwrap();
    assert_eq!(
        global
            .clone()
            .merge(Config::default())
            .dashboard
            .input_exit_key(),
        InputExitKey::Ctrl('q')
    );
    let project: Config = serde_yaml::from_str("dashboard:\n  input_exit_key: Esc\n").unwrap();
    assert_eq!(
        global.merge(project).dashboard.input_exit_key(),
        InputExitKey::Escape
    );
}

#[test]
fn dashboard_worktrees_tab_defaults_parses_and_merges() {
    assert!(Config::default().dashboard.worktrees_tab());
    let global: Config = serde_yaml::from_str("dashboard:\n  worktrees_tab: false\n").unwrap();
    assert!(!global.dashboard.worktrees_tab());
    assert!(
        !global
            .clone()
            .merge(Config::default())
            .dashboard
            .worktrees_tab()
    );
    let project: Config = serde_yaml::from_str("dashboard:\n  worktrees_tab: true\n").unwrap();
    assert!(global.merge(project).dashboard.worktrees_tab());
}

#[test]
fn dashboard_usage_block_at_pct_defaults_clamps_and_merges() {
    assert_eq!(Config::default().dashboard.usage_block_at_pct(), 80);

    let global: Config = serde_yaml::from_str("dashboard:\n  usage_block_at_pct: 90\n").unwrap();
    let project: Config = serde_yaml::from_str("dashboard:\n  usage_block_at_pct: 200\n").unwrap();
    let kept = global.clone().merge(Config::default()).dashboard;
    assert_eq!(kept.usage_block_at_pct(), 90);
    assert_eq!(global.merge(project).dashboard.usage_block_at_pct(), 100);
}

#[test]
fn dashboard_usage_command_defaults_and_parses() {
    let config = Config::default();
    assert_eq!(config.dashboard.usage_command(), None);
    assert_eq!(config.dashboard.usage_interval(), 60);
    assert_eq!(config.dashboard.usage_timeout(), 10);

    let config: Config = serde_yaml::from_str(
        "dashboard:\n  usage_command: toktop quota\n  usage_interval: 2\n  usage_timeout: 0\n",
    )
    .unwrap();
    assert_eq!(config.dashboard.usage_command(), Some("toktop quota"));
    assert_eq!(config.dashboard.usage_interval(), 5);
    assert_eq!(config.dashboard.usage_timeout(), 1);

    assert!(!config.dashboard.usage_disabled());
    let blank: Config = serde_yaml::from_str("dashboard:\n  usage_command: '  '\n").unwrap();
    assert!(blank.dashboard.usage_disabled());
    assert_eq!(blank.dashboard.usage_command(), None);
}

#[test]
fn dashboard_usage_command_falls_back_to_deprecated_status_keys() {
    let legacy: Config = serde_yaml::from_str(
        "dashboard:\n  status_command: toktop status\n  status_interval: 15\n  status_timeout: 4\n",
    )
    .unwrap();
    assert_eq!(legacy.dashboard.usage_command(), Some("toktop status"));
    assert_eq!(legacy.dashboard.usage_interval(), 15);
    assert_eq!(legacy.dashboard.usage_timeout(), 4);

    let both: Config = serde_yaml::from_str(
            "dashboard:\n  usage_command: toktop quota\n  status_command: toktop status\n  usage_interval: 30\n  status_interval: 15\n  usage_timeout: 8\n  status_timeout: 4\n",
        )
        .unwrap();
    assert_eq!(both.dashboard.usage_command(), Some("toktop quota"));
    assert_eq!(both.dashboard.usage_interval(), 30);
    assert_eq!(both.dashboard.usage_timeout(), 8);
}

#[test]
fn dashboard_usage_command_project_overrides_global() {
    let global: Config = serde_yaml::from_str(
        "dashboard:\n  usage_command: a\n  usage_interval: 30\n  usage_timeout: 12\n",
    )
    .unwrap();
    let project: Config = serde_yaml::from_str("dashboard:\n  usage_command: b\n").unwrap();
    let merged = global.clone().merge(project).dashboard;
    assert_eq!(merged.usage_command(), Some("b"));
    assert_eq!(merged.usage_interval(), 30);
    assert_eq!(merged.usage_timeout(), 12);

    let global_legacy: Config =
        serde_yaml::from_str("dashboard:\n  status_command: old\n  status_interval: 25\n").unwrap();
    let project_new: Config = serde_yaml::from_str("dashboard:\n  usage_command: new\n").unwrap();
    let merged_new = global_legacy.merge(project_new).dashboard;
    assert_eq!(merged_new.usage_command(), Some("new"));
    assert_eq!(merged_new.usage_interval(), 25);

    let project_legacy: Config =
        serde_yaml::from_str("dashboard:\n  status_command: override\n").unwrap();
    let merged_legacy = global.clone().merge(project_legacy).dashboard;
    assert_eq!(merged_legacy.usage_command(), Some("override"));

    let project_disable: Config =
        serde_yaml::from_str("dashboard:\n  usage_command: ' '\n").unwrap();
    assert_eq!(
        global.merge(project_disable).dashboard.usage_command(),
        None
    );
}

#[test]
fn costs_config_defaults_parses_and_merges() {
    let default_cfg = Config::default();
    assert_eq!(default_cfg.costs.command(), None);
    assert_eq!(default_cfg.costs.interval(), 60);
    assert_eq!(default_cfg.costs.timeout(), 10);
    assert_eq!(default_cfg.costs.output_limit_bytes(), 4 * 1024 * 1024);
    assert_eq!(default_cfg.costs.stderr_limit_bytes(), 4 * 1024);
    assert_eq!(default_cfg.costs.poll_interval_ms(), 10);

    let global: Config = serde_yaml::from_str(
            "costs:\n  command: toktop cost --json\n  interval: 2\n  timeout: 0\n  output_limit_bytes: 512\n  stderr_limit_bytes: 1024\n  poll_interval_ms: 15\n",
        )
        .unwrap();
    assert_eq!(global.costs.command(), Some("toktop cost --json"));
    assert_eq!(global.costs.interval(), 5);
    assert_eq!(global.costs.timeout(), 1);
    assert_eq!(global.costs.output_limit_bytes(), 512);
    assert_eq!(global.costs.stderr_limit_bytes(), 1024);
    assert_eq!(global.costs.poll_interval_ms(), 15);

    let project: Config =
        serde_yaml::from_str("costs:\n  timeout: 20\n  output_limit_bytes: 2048\n").unwrap();
    let merged = global.clone().merge(project).costs;
    assert_eq!(merged.command(), Some("toktop cost --json"));
    assert_eq!(merged.interval(), 5);
    assert_eq!(merged.timeout(), 20);
    assert_eq!(merged.output_limit_bytes(), 2048);
    assert_eq!(merged.stderr_limit_bytes(), 1024);
    assert_eq!(merged.poll_interval_ms(), 15);

    let disable: Config = serde_yaml::from_str("costs:\n  command: '  '\n").unwrap();
    assert_eq!(global.merge(disable).costs.command(), None);
    let minimum: Config =
        serde_yaml::from_str("costs:\n  output_limit_bytes: 0\n  poll_interval_ms: 0\n").unwrap();
    assert_eq!(minimum.costs.output_limit_bytes(), 1);
    assert_eq!(minimum.costs.poll_interval_ms(), 1);
}

#[test]
fn dashboard_layout_defaults_to_stacked() {
    assert_eq!(
        Config::default().dashboard.layout.unwrap_or_default(),
        DashboardLayout::Stacked
    );
}

#[test]
fn dashboard_layout_parses_and_merges() {
    let global: Config = serde_yaml::from_str("dashboard:\n  layout: side_by_side\n").unwrap();
    assert_eq!(
        global.clone().merge(Config::default()).dashboard.layout,
        Some(DashboardLayout::SideBySide)
    );
    let project: Config = serde_yaml::from_str("dashboard:\n  layout: stacked\n").unwrap();
    assert_eq!(
        global.merge(project).dashboard.layout,
        Some(DashboardLayout::Stacked)
    );
    let project: Config = serde_yaml::from_str("dashboard:\n  layout: side_by_side\n").unwrap();
    assert_eq!(
        Config::default().merge(project).dashboard.layout,
        Some(DashboardLayout::SideBySide)
    );
    assert!(serde_yaml::from_str::<Config>("dashboard:\n  layout: sideways\n").is_err());
}

#[test]
fn agent_columns_default_when_unset() {
    let config = Config::default();
    assert_eq!(
        config.dashboard.agent_columns(),
        vec![
            AgentColumn::Number,
            AgentColumn::Project,
            AgentColumn::Worktree,
            AgentColumn::Machine,
            AgentColumn::Git,
            AgentColumn::Pr,
            AgentColumn::Status,
            AgentColumn::Label,
            AgentColumn::Time,
            AgentColumn::Title
        ]
    );
}

#[test]
fn agent_columns_follow_configured_order() {
    let config: Config = serde_yaml::from_str(
            "dashboard:\n  agent_columns: [title, pr_title, pr_issues, status, number, worktree, git, pr, window, project, time]\n",
        )
        .expect("config parses");
    assert_eq!(
        config.dashboard.agent_columns(),
        vec![
            AgentColumn::Title,
            AgentColumn::PrTitle,
            AgentColumn::PrIssues,
            AgentColumn::Status,
            AgentColumn::Number,
            AgentColumn::Worktree,
            AgentColumn::Git,
            AgentColumn::Pr,
            AgentColumn::Window,
            AgentColumn::Project,
            AgentColumn::Time
        ]
    );
}

#[test]
fn agent_columns_drop_duplicates_and_allow_omitting() {
    let config: Config =
        serde_yaml::from_str("dashboard:\n  agent_columns: [title, title, status]\n")
            .expect("config parses");
    assert_eq!(
        config.dashboard.agent_columns(),
        vec![AgentColumn::Title, AgentColumn::Status]
    );
}

#[test]
fn agent_columns_empty_list_falls_back_to_default() {
    let config: Config =
        serde_yaml::from_str("dashboard:\n  agent_columns: []\n").expect("config parses");
    assert_eq!(config.dashboard.agent_columns(), DEFAULT_AGENT_COLUMNS);
}

#[test]
fn agent_columns_project_overrides_global() {
    let global: Config = serde_yaml::from_str("dashboard:\n  agent_columns: [status, title]\n")
        .expect("config parses");
    let project: Config = serde_yaml::from_str("dashboard:\n  agent_columns: [title, status]\n")
        .expect("config parses");
    assert_eq!(
        global.merge(project).dashboard.agent_columns(),
        vec![AgentColumn::Title, AgentColumn::Status]
    );
}

#[test]
fn agent_columns_inherit_global_when_project_unset() {
    let global: Config = serde_yaml::from_str("dashboard:\n  agent_columns: [status, title]\n")
        .expect("config parses");
    assert_eq!(
        global.merge(Config::default()).dashboard.agent_columns(),
        vec![AgentColumn::Status, AgentColumn::Title]
    );
}

#[test]
fn worktree_columns_default_when_unset() {
    let config = Config::default();
    assert_eq!(
        config.dashboard.worktree_columns(),
        vec![
            WorktreeColumn::Number,
            WorktreeColumn::Project,
            WorktreeColumn::Worktree,
            WorktreeColumn::Git,
            WorktreeColumn::Pr,
            WorktreeColumn::Mux,
            WorktreeColumn::Age,
            WorktreeColumn::Agent
        ]
    );
}

#[test]
fn worktree_columns_follow_configured_order() {
    let config: Config = serde_yaml::from_str(
            "dashboard:\n  worktree_columns: [agent, pr_title, pr_issues, mux, number, worktree, git, pr, project, age]\n",
        )
        .expect("config parses");
    assert_eq!(
        config.dashboard.worktree_columns(),
        vec![
            WorktreeColumn::Agent,
            WorktreeColumn::PrTitle,
            WorktreeColumn::PrIssues,
            WorktreeColumn::Mux,
            WorktreeColumn::Number,
            WorktreeColumn::Worktree,
            WorktreeColumn::Git,
            WorktreeColumn::Pr,
            WorktreeColumn::Project,
            WorktreeColumn::Age
        ]
    );
}

#[test]
fn worktree_columns_drop_duplicates_and_allow_omitting() {
    let config: Config =
        serde_yaml::from_str("dashboard:\n  worktree_columns: [agent, agent, mux]\n")
            .expect("config parses");
    assert_eq!(
        config.dashboard.worktree_columns(),
        vec![WorktreeColumn::Agent, WorktreeColumn::Mux]
    );
}

#[test]
fn worktree_columns_empty_list_falls_back_to_default() {
    let config: Config =
        serde_yaml::from_str("dashboard:\n  worktree_columns: []\n").expect("config parses");
    assert_eq!(
        config.dashboard.worktree_columns(),
        DEFAULT_WORKTREE_COLUMNS
    );
}

#[test]
fn worktree_columns_project_overrides_global() {
    let global: Config = serde_yaml::from_str("dashboard:\n  worktree_columns: [mux, agent]\n")
        .expect("config parses");
    let project: Config = serde_yaml::from_str("dashboard:\n  worktree_columns: [agent, mux]\n")
        .expect("config parses");
    assert_eq!(
        global.merge(project).dashboard.worktree_columns(),
        vec![WorktreeColumn::Agent, WorktreeColumn::Mux]
    );
}

#[test]
fn worktree_columns_inherit_global_when_project_unset() {
    let global: Config = serde_yaml::from_str("dashboard:\n  worktree_columns: [mux, agent]\n")
        .expect("config parses");
    assert_eq!(
        global.merge(Config::default()).dashboard.worktree_columns(),
        vec![WorktreeColumn::Mux, WorktreeColumn::Agent]
    );
}

#[test]
fn worktree_columns_reject_unknown_names() {
    let error =
        serde_yaml::from_str::<Config>("dashboard:\n  worktree_columns: [title]\n").unwrap_err();
    assert!(error.to_string().contains("unknown variant `title`"));
}

#[test]
fn worktree_columns_empty_project_list_resets_global_to_defaults() {
    let global: Config = serde_yaml::from_str("dashboard:\n  worktree_columns: [agent]\n")
        .expect("global config parses");
    let project: Config = serde_yaml::from_str("dashboard:\n  worktree_columns: []\n")
        .expect("project config parses");
    assert_eq!(
        global.merge(project).dashboard.worktree_columns(),
        DEFAULT_WORKTREE_COLUMNS
    );
}

#[test]
fn test_dashboard_sort_mode_project_overrides_global() {
    let global = cfg(|config| {
        config.dashboard.sort_mode = Some("priority".into());
    });
    let project = cfg(|config| {
        config.dashboard.sort_mode = Some("recency".into());
    });
    let merged = global.merge(project);
    assert_eq!(merged.dashboard.sort_mode.as_deref(), Some("recency"));
}

#[test]
fn test_dashboard_sort_mode_project_only_inherited() {
    let global = Config::default();
    let project = cfg(|config| {
        config.dashboard.sort_mode = Some("recency".into());
    });
    let merged = global.merge(project);
    assert_eq!(merged.dashboard.sort_mode.as_deref(), Some("recency"));
}

#[test]
fn test_dashboard_sort_mode_defaults_none() {
    assert_eq!(Config::default().dashboard.sort_mode, None);
}
