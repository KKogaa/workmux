use crate::config::Config;
use crate::config::SidebarEnterAction;
use crate::config::SidebarHeight;
use crate::config::SidebarPosition;
use crate::config::SidebarWidth;

#[test]
fn project_configuration_cannot_replace_global_views() {
    let global: Config =
        serde_yaml::from_str("sidebar:\n  views:\n    - {name: Global, sessions: [foo]}\n")
            .unwrap();
    let local: Config =
        serde_yaml::from_str("sidebar:\n  views:\n    - {name: Local, sessions: [bar]}\n").unwrap();
    assert_eq!(global.merge(local).sidebar.views.unwrap()[0].name, "Global");
}

#[test]
fn sidebar_position_and_height_parse() {
    let yaml = r#"
sidebar:
  position: top
  height: "10%"
  horizontal:
    item_width: 32
"#;
    let config: Config = serde_yaml::from_str(yaml).unwrap();

    assert_eq!(config.sidebar.position, Some(SidebarPosition::Top));
    assert_eq!(config.sidebar.height, Some(SidebarHeight::Percent(10)));
    assert_eq!(config.sidebar.horizontal.item_width, Some(32));
    assert_eq!(config.sidebar.horizontal.item_width(), 32);
}

#[test]
fn sidebar_enter_action_defaults_parses_and_merges() {
    assert_eq!(
        Config::default().sidebar.enter_action(),
        SidebarEnterAction::Focus
    );

    let global: Config = serde_yaml::from_str("sidebar:\n  enter_action: select\n").unwrap();
    assert_eq!(global.sidebar.enter_action(), SidebarEnterAction::Select);
    assert_eq!(
        global
            .clone()
            .merge(Config::default())
            .sidebar
            .enter_action(),
        SidebarEnterAction::Select
    );

    let project: Config = serde_yaml::from_str("sidebar:\n  enter_action: focus\n").unwrap();
    assert_eq!(
        global.merge(project).sidebar.enter_action(),
        SidebarEnterAction::Focus
    );

    assert!(serde_yaml::from_str::<Config>("sidebar:\n  enter_action: preview\n").is_err());
}

#[test]
fn sidebar_position_and_height_merge_per_field() {
    let global: Config = serde_yaml::from_str(
        r#"
sidebar:
  position: top
  width: 40
  height: 3
  horizontal:
    item_width: 36
"#,
    )
    .unwrap();
    let project: Config = serde_yaml::from_str(
        r#"
sidebar:
  height: 4
"#,
    )
    .unwrap();

    let merged = global.merge(project);

    assert_eq!(merged.sidebar.position, Some(SidebarPosition::Top));
    assert_eq!(merged.sidebar.width, Some(SidebarWidth::Absolute(40)));
    assert_eq!(merged.sidebar.height, Some(SidebarHeight::Absolute(4)));
    assert_eq!(merged.sidebar.horizontal.item_width, Some(36));
}

#[test]
fn sidebar_grouping_is_opt_in_and_brings_folding_with_it() {
    let default_config = Config::default();
    assert_eq!(default_config.sidebar.group_by(), None);

    let grouped: Config = serde_yaml::from_str("sidebar:\n  group_by: project\n").unwrap();
    assert_eq!(
        grouped.sidebar.group_by(),
        Some(crate::config::SidebarGroupBy::Project)
    );
    assert!(grouped.sidebar.collapse_stale());

    let unfolded: Config = serde_yaml::from_str(
        r#"
sidebar:
  group_by: session
  collapse_stale: false
"#,
    )
    .unwrap();
    assert_eq!(
        unfolded.sidebar.group_by(),
        Some(crate::config::SidebarGroupBy::Session)
    );
    assert!(!unfolded.sidebar.collapse_stale());

    for raw in [
        "sidebar:\n  group_by: none\n",
        "sidebar:\n  group_by: off\n",
    ] {
        let off: Config = serde_yaml::from_str(raw).unwrap();
        assert_eq!(off.sidebar.group_by(), None);
    }
}

#[test]
fn sidebar_git_status_defaults_true_and_ignores_project_override() {
    let default_config = Config::default();
    assert!(default_config.sidebar.git_status());

    let global: Config = serde_yaml::from_str(
        r#"
sidebar:
  git_status: false
"#,
    )
    .unwrap();
    let project: Config = serde_yaml::from_str(
        r#"
sidebar:
  git_status: true
"#,
    )
    .unwrap();
    let merged = global.merge(project);

    assert_eq!(merged.sidebar.git_status, Some(false));
    assert!(!merged.sidebar.git_status());
}

#[test]
fn sidebar_dim_stale_defaults_true_and_merges_per_field() {
    let default_config = Config::default();
    assert!(default_config.sidebar.dim_stale());

    let global: Config = serde_yaml::from_str(
        r#"
sidebar:
  dim_stale: false
"#,
    )
    .unwrap();
    let project: Config = serde_yaml::from_str("sidebar: {}\n").unwrap();
    let merged = global.merge(project);

    assert_eq!(merged.sidebar.dim_stale, Some(false));
    assert!(!merged.sidebar.dim_stale());
}

#[test]
fn merge_sidebar_templates_inherits_unset_fields() {
    let mut global = Config::default();
    global.sidebar.templates = Some(crate::config::TemplatesConfig {
        compact: Some("{primary}".into()),
        tiles: Some(vec!["{primary}".into()]),
        horizontal: Some(vec!["{secondary}".into()]),
        grouped: Some(crate::config::GroupedTemplatesConfig {
            header: Some("{group}".into()),
            tiles: Some(vec!["{primary}".into()]),
            ..Default::default()
        }),
    });
    let mut project = Config::default();
    project.sidebar.templates = Some(crate::config::TemplatesConfig {
        grouped: Some(crate::config::GroupedTemplatesConfig {
            tiles: Some(vec!["{pane_title}".into()]),
            ..Default::default()
        }),
        ..Default::default()
    });

    let templates = global.merge(project).sidebar.templates.unwrap();
    assert_eq!(templates.compact.as_deref(), Some("{primary}"));
    assert_eq!(templates.tiles, Some(vec!["{primary}".to_string()]));
    assert_eq!(templates.horizontal, Some(vec!["{secondary}".to_string()]));

    let grouped = templates.grouped.unwrap();
    assert_eq!(grouped.header.as_deref(), Some("{group}"));
    assert_eq!(grouped.tiles, Some(vec!["{pane_title}".to_string()]));
}

#[test]
fn sidebar_grouping_and_sort_reject_unknown_values() {
    let error = serde_yaml::from_str::<Config>("sidebar:\n  group_by: proj\n").unwrap_err();
    assert!(error.to_string().contains("unknown variant"));
    let error = serde_yaml::from_str::<Config>("sidebar:\n  sort: urgency\n").unwrap_err();
    assert!(error.to_string().contains("unknown variant"));
}
