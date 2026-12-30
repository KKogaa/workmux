use crate::config::Config;
use crate::config::FileConfig;

#[test]
fn merge_keep_parses_boolean_values() {
    let enabled: Config = serde_yaml::from_str("merge_keep: true").unwrap();
    assert_eq!(enabled.merge_keep, Some(true));

    let disabled: Config = serde_yaml::from_str("merge_keep: false").unwrap();
    assert_eq!(disabled.merge_keep, Some(false));
}

#[test]
fn confirm_unmerged_removal_parses_boolean_values() {
    let enabled: Config = serde_yaml::from_str("confirm_unmerged_removal: true").unwrap();
    assert_eq!(enabled.confirm_unmerged_removal, Some(true));

    let disabled: Config = serde_yaml::from_str("confirm_unmerged_removal: false").unwrap();
    assert_eq!(disabled.confirm_unmerged_removal, Some(false));
}

#[test]
fn remote_files_merge_independently() {
    let global: Config = serde_yaml::from_str(
            "files: {symlink: [local-cache]}\nremote_files: {copy: [global-copy], symlink: [global-seed]}",
        ).unwrap();
    for yaml in ["{}", "remote_files: {}"] {
        let merged = global.clone().merge(serde_yaml::from_str(yaml).unwrap());
        assert_eq!(merged.remote_files.copy.unwrap(), ["global-copy"]);
        assert_eq!(merged.remote_files.symlink.unwrap(), ["global-seed"]);
    }
    let project =
        serde_yaml::from_str("remote_files: {copy: [before, '<global>', after], symlink: []}")
            .unwrap();
    let merged = global.clone().merge(project);
    assert_eq!(
        merged.remote_files.copy.unwrap(),
        ["before", "global-copy", "after"]
    );
    assert!(merged.remote_files.symlink.unwrap().is_empty());
    assert_eq!(merged.files.symlink.unwrap(), ["local-cache"]);
    let project = serde_yaml::from_str("remote_files: {copy: [project-copy]}").unwrap();
    assert_eq!(
        global.merge(project).remote_files.copy.unwrap(),
        ["project-copy"]
    );
    let local: Config = serde_yaml::from_str("files: {copy: [local]}").unwrap();
    assert!(local.remote_files.copy.is_none());
    assert!(local.remote_files.symlink.is_none());
}

#[test]
fn missing_global_lists_expand_placeholder_to_empty() {
    let project = Config {
        post_create: Some(vec![
            "post-before".to_string(),
            "<global>".to_string(),
            "post-after".to_string(),
        ]),
        pre_merge: Some(vec!["<global>".to_string()]),
        pre_remove: Some(vec![
            "remove-before".to_string(),
            "<global>".to_string(),
            "remove-after".to_string(),
        ]),
        files: FileConfig {
            copy: Some(vec!["<global>".to_string()]),
            symlink: Some(vec![
                "symlink-before".to_string(),
                "<global>".to_string(),
                "symlink-after".to_string(),
            ]),
        },
        ..Default::default()
    };

    let merged = Config::default().merge(project);

    assert_eq!(
        merged.post_create,
        Some(vec!["post-before".to_string(), "post-after".to_string()])
    );
    assert_eq!(merged.pre_merge, Some(vec![]));
    assert_eq!(
        merged.pre_remove,
        Some(vec![
            "remove-before".to_string(),
            "remove-after".to_string()
        ])
    );
    assert_eq!(merged.files.copy, Some(vec![]));
    assert_eq!(
        merged.files.symlink,
        Some(vec![
            "symlink-before".to_string(),
            "symlink-after".to_string()
        ])
    );
}

#[test]
fn merge_keep_project_false_overrides_global_true() {
    let global = Config {
        merge_keep: Some(true),
        ..Default::default()
    };
    let project = Config {
        merge_keep: Some(false),
        ..Default::default()
    };

    let merged = global.merge(project);
    assert_eq!(merged.merge_keep, Some(false));
}

#[test]
fn confirm_unmerged_removal_project_overrides_global() {
    let global = Config {
        confirm_unmerged_removal: Some(true),
        ..Default::default()
    };
    let project = Config {
        confirm_unmerged_removal: Some(false),
        ..Default::default()
    };

    let merged = global.merge(project);
    assert_eq!(merged.confirm_unmerged_removal, Some(false));
}

#[test]
fn github_accounts_is_global_only() {
    let global: Config =
        serde_yaml::from_str("github_accounts:\n  ExampleOwner: example-login").unwrap();
    let project: Config =
        serde_yaml::from_str("github_accounts:\n  OtherOwner: other-login").unwrap();

    let merged = global.merge(project);
    assert_eq!(merged.github_accounts.len(), 1);
    assert_eq!(
        merged
            .github_accounts
            .get("ExampleOwner")
            .map(String::as_str),
        Some("example-login")
    );
}

#[test]
fn webhooks_over_tailscale_is_global_only() {
    let global: Config = serde_yaml::from_str("web: {port: 4000}").unwrap();
    let project: Config = serde_yaml::from_str("web: {webhooks_over_tailscale: true}").unwrap();

    let merged = global.merge(project);
    assert!(!merged.web.webhooks_over_tailscale());
    assert_eq!(merged.web.port, Some(4000));

    let global_on: Config = serde_yaml::from_str("web: {webhooks_over_tailscale: true}").unwrap();
    let project_off: Config =
        serde_yaml::from_str("web: {webhooks_over_tailscale: false}").unwrap();
    assert!(global_on.merge(project_off).web.webhooks_over_tailscale());
}
