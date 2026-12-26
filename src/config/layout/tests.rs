use crate::config::Config;
use crate::config::LayoutConfig;
use crate::config::PaneConfig;
use crate::config::SplitDirection;
use crate::config::WindowConfig;
use crate::config::testing::pane;
use crate::config::testing::split_pane;
use crate::config::validate_layouts_config;
use crate::config::validate_windows_config;
use std::collections::HashMap;

#[test]
fn parse_windows_config_named() {
    let yaml = r#"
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
"#;
    let config: Config = serde_yaml::from_str(yaml).unwrap();
    let windows = config.windows.unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].name.as_deref(), Some("editor"));
    assert_eq!(windows[0].panes.as_ref().unwrap().len(), 2);
    assert_eq!(windows[1].name.as_deref(), Some("tests"));
    assert_eq!(windows[1].panes.as_ref().unwrap().len(), 1);
}

#[test]
fn parse_windows_config_unnamed() {
    let yaml = r#"
windows:
  - panes:
      - command: tail -f app.log
"#;
    let config: Config = serde_yaml::from_str(yaml).unwrap();
    let windows = config.windows.unwrap();
    assert_eq!(windows.len(), 1);
    assert!(windows[0].name.is_none());
}

#[test]
fn parse_windows_config_mixed() {
    let yaml = r#"
windows:
  - name: editor
    panes:
      - command: <agent>
        focus: true
  - panes:
      - command: tail -f app.log
"#;
    let config: Config = serde_yaml::from_str(yaml).unwrap();
    let windows = config.windows.unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].name.as_deref(), Some("editor"));
    assert!(windows[1].name.is_none());
}

#[test]
fn validate_windows_config_empty_errors() {
    let result = validate_windows_config(&[]);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("must not be empty")
    );
}

#[test]
fn validate_windows_config_valid() {
    let windows = vec![
        WindowConfig {
            name: Some("editor".to_string()),
            panes: Some(vec![crate::config::PaneConfig {
                command: Some("<agent>".to_string()),
                focus: true,
                ..Default::default()
            }]),
        },
        WindowConfig {
            name: None,
            panes: Some(vec![crate::config::PaneConfig {
                command: Some("tail -f app.log".to_string()),
                ..Default::default()
            }]),
        },
    ];
    assert!(validate_windows_config(&windows).is_ok());
}

#[test]
fn validate_windows_config_bad_pane_errors() {
    let windows = vec![WindowConfig {
        name: Some("bad".to_string()),
        panes: Some(vec![crate::config::PaneConfig {
            split: Some(crate::config::SplitDirection::Horizontal),
            ..Default::default()
        }]),
    }];
    let result = validate_windows_config(&windows);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Window 0"));
}

#[test]
fn merge_project_windows_overrides_global_panes() {
    let global = Config {
        panes: Some(vec![crate::config::PaneConfig {
            command: Some("vim".to_string()),
            focus: true,
            ..Default::default()
        }]),
        ..Default::default()
    };
    let project = Config {
        windows: Some(vec![
            WindowConfig {
                name: Some("editor".to_string()),
                panes: None,
            },
            WindowConfig {
                name: Some("tests".to_string()),
                panes: None,
            },
        ]),
        ..Default::default()
    };

    let merged = global.merge(project);
    assert!(merged.windows.is_some());
    assert!(merged.panes.is_none());
    assert_eq!(merged.windows.unwrap().len(), 2);
}

#[test]
fn merge_project_panes_overrides_global_windows() {
    let global = Config {
        windows: Some(vec![WindowConfig {
            name: Some("global-window".to_string()),
            panes: None,
        }]),
        ..Default::default()
    };
    let project = Config {
        panes: Some(vec![crate::config::PaneConfig {
            command: Some("vim".to_string()),
            focus: true,
            ..Default::default()
        }]),
        ..Default::default()
    };

    let merged = global.merge(project);
    assert!(merged.panes.is_some());
    assert!(merged.windows.is_none());
}

#[test]
fn merge_global_windows_inherited_when_no_project_layout() {
    let global = Config {
        windows: Some(vec![WindowConfig {
            name: Some("global-window".to_string()),
            panes: None,
        }]),
        ..Default::default()
    };
    let project = Config::default();

    let merged = global.merge(project);
    assert!(merged.windows.is_some());
    assert!(merged.panes.is_none());
}

#[test]
fn deserialize_layouts() {
    let yaml = r#"
layouts:
  design:
    panes:
      - command: "<agent:claude>"
        focus: true
      - command: "<agent:codex>"
        split: vertical
  review:
    panes:
      - command: "<agent:claude>"
"#;
    let config: Config = serde_yaml::from_str(yaml).unwrap();
    let layouts = config.layouts.unwrap();
    assert_eq!(layouts.len(), 2);
    assert!(layouts.contains_key("design"));
    assert_eq!(layouts["design"].panes.len(), 2);
    assert_eq!(layouts["review"].panes.len(), 1);
}

#[test]
fn deserialize_layouts_absent() {
    let yaml = "agent: claude";
    let config: Config = serde_yaml::from_str(yaml).unwrap();
    assert!(config.layouts.is_none());
}

#[test]
fn validate_layouts_valid() {
    let mut layouts = HashMap::new();
    layouts.insert(
        "test".to_string(),
        LayoutConfig {
            panes: vec![
                PaneConfig {
                    focus: true,
                    ..pane("<agent:claude>")
                },
                split_pane("vim"),
            ],
        },
    );
    assert!(validate_layouts_config(&layouts).is_ok());
}

#[test]
fn validate_panes_multiple_zoom_fails() {
    let panes = vec![
        PaneConfig {
            zoom: true,
            ..pane("vim")
        },
        PaneConfig {
            zoom: true,
            ..split_pane("echo hi")
        },
    ];
    let err = crate::config::validate_panes_config(&panes).unwrap_err();
    assert!(err.to_string().contains("Only one pane"));
}

#[test]
fn validate_panes_single_zoom_ok() {
    let panes = vec![
        PaneConfig {
            zoom: true,
            ..pane("vim")
        },
        split_pane("echo hi"),
    ];
    assert!(crate::config::validate_panes_config(&panes).is_ok());
}

#[test]
fn validate_panes_stacked_split_ok() {
    let panes = vec![
        pane("vim"),
        PaneConfig {
            command: Some("tail -f app.log".into()),
            split: Some(SplitDirection::Stacked),
            ..Default::default()
        },
    ];
    assert!(crate::config::validate_panes_config(&panes).is_ok());
}

#[test]
fn validate_panes_stacked_split_rejects_size() {
    let panes = vec![
        pane("vim"),
        PaneConfig {
            command: Some("tail -f app.log".into()),
            split: Some(SplitDirection::Stacked),
            size: Some(10),
            ..Default::default()
        },
    ];
    let err = crate::config::validate_panes_config(&panes).unwrap_err();
    assert!(err.to_string().contains("split: stacked"));
}

#[test]
fn validate_panes_empty_name_fails() {
    let panes = vec![PaneConfig {
        name: Some("  ".into()),
        ..pane("vim")
    }];

    let err = crate::config::validate_panes_config(&panes).unwrap_err();
    assert!(err.to_string().contains("empty 'name'"));
}

#[test]
fn stacked_split_deserializes_from_yaml() {
    let yaml = r#"
panes:
  - command: vim
  - command: tail -f app.log
    split: stacked
"#;
    let config: crate::config::Config = serde_yaml::from_str(yaml).unwrap();
    let panes = config.panes.unwrap();
    assert_eq!(panes[1].split, Some(SplitDirection::Stacked));
}

#[test]
fn pane_name_deserializes_from_yaml() {
    let yaml = r#"
panes:
  - command: vim
    name: editor
  - command: tail -f app.log
    name: logs
    split: horizontal
"#;
    let config: crate::config::Config = serde_yaml::from_str(yaml).unwrap();
    let panes = config.panes.unwrap();
    assert_eq!(panes[0].name.as_deref(), Some("editor"));
    assert_eq!(panes[1].name.as_deref(), Some("logs"));
}

#[test]
fn zoom_deserializes_from_yaml() {
    let yaml = r#"
panes:
  - command: vim
    zoom: true
  - command: echo hi
    split: horizontal
"#;
    let config: crate::config::Config = serde_yaml::from_str(yaml).unwrap();
    let panes = config.panes.unwrap();
    assert!(panes[0].zoom);
    assert!(!panes[1].zoom);
}

#[test]
fn target_deserializes_from_yaml() {
    let yaml = r#"
panes:
  - command: vim
    focus: true
  - command: pnpm install
    split: vertical
    size: 15
  - command: echo hi
    split: horizontal
    target: 0
"#;
    let config: crate::config::Config = serde_yaml::from_str(yaml).unwrap();
    let panes = config.panes.unwrap();
    assert_eq!(panes[1].size, Some(15));
    assert_eq!(panes[2].target, Some(0));
    assert_eq!(panes[2].size, None);
}

#[test]
fn validate_panes_target_can_reference_previous_pane() {
    let panes = vec![
        PaneConfig {
            command: Some("vim".to_string()),
            focus: true,
            ..Default::default()
        },
        PaneConfig {
            command: Some("hi".to_string()),
            split: Some(SplitDirection::Horizontal),
            ..Default::default()
        },
        PaneConfig {
            command: Some("pnpm install".to_string()),
            split: Some(SplitDirection::Vertical),
            size: Some(15),
            target: Some(0),
            ..Default::default()
        },
    ];

    assert!(crate::config::validate_panes_config(&panes).is_ok());
}

#[test]
fn validate_panes_target_must_reference_existing_pane() {
    let panes = vec![
        PaneConfig {
            command: Some("nvim".to_string()),
            ..Default::default()
        },
        PaneConfig {
            command: Some("make install".to_string()),
            split: Some(SplitDirection::Vertical),
            target: Some(1),
            ..Default::default()
        },
    ];

    let err = crate::config::validate_panes_config(&panes).unwrap_err();
    assert!(err.to_string().contains("invalid target 1"));
}

#[test]
fn validate_layouts_invalid_first_pane_has_split() {
    let mut layouts = HashMap::new();
    layouts.insert(
        "bad".to_string(),
        LayoutConfig {
            panes: vec![PaneConfig {
                split: Some(SplitDirection::Horizontal),
                ..Default::default()
            }],
        },
    );
    let err = validate_layouts_config(&layouts).unwrap_err();
    assert!(
        err.to_string().contains("layout 'bad'"),
        "error should mention layout name: {}",
        err
    );
}

#[test]
fn merge_layouts_project_extends_global() {
    let global = Config {
        layouts: Some(HashMap::from([(
            "a".into(),
            LayoutConfig { panes: vec![] },
        )])),
        ..Default::default()
    };
    let project = Config {
        layouts: Some(HashMap::from([(
            "b".into(),
            LayoutConfig { panes: vec![] },
        )])),
        ..Default::default()
    };
    let merged = global.merge(project);
    let layouts = merged.layouts.unwrap();
    assert!(layouts.contains_key("a"));
    assert!(layouts.contains_key("b"));
}

#[test]
fn merge_layouts_project_overrides_collision() {
    let global = Config {
        layouts: Some(HashMap::from([(
            "shared".into(),
            LayoutConfig {
                panes: vec![PaneConfig {
                    command: Some("global-cmd".into()),
                    ..Default::default()
                }],
            },
        )])),
        ..Default::default()
    };
    let project = Config {
        layouts: Some(HashMap::from([(
            "shared".into(),
            LayoutConfig {
                panes: vec![PaneConfig {
                    command: Some("project-cmd".into()),
                    ..Default::default()
                }],
            },
        )])),
        ..Default::default()
    };
    let merged = global.merge(project);
    let layouts = merged.layouts.unwrap();
    assert_eq!(
        layouts["shared"].panes[0].command.as_deref(),
        Some("project-cmd")
    );
}

#[test]
fn merge_layouts_global_used_when_project_has_none() {
    let global = Config {
        layouts: Some(HashMap::from([(
            "a".into(),
            LayoutConfig { panes: vec![] },
        )])),
        ..Default::default()
    };
    let project = Config::default();
    let merged = global.merge(project);
    let layouts = merged.layouts.unwrap();
    assert!(layouts.contains_key("a"));
}
