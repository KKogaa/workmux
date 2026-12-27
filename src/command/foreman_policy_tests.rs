use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::*;
use crate::test_support::{ISOLATED_TEST_CANARY, is_isolated_child, run_isolated_test};

const FAKE_TMUX: &str = r#"#!/bin/sh
case "$1" in
  list-panes) cat "$HOME/panes" 2>/dev/null ;;
  display-message) [ "$3" = '#{start_time}:#{pid}' ] && cat "$HOME/boot" ;;
  new-window) printf '%s\n' "$*" >> "$HOME/new-windows"; echo %9 ;;
esac
exit 0
"#;

fn executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn pane(pane_id: &str, window: &str) -> String {
    let fields = [
        pane_id, "1", "zsh", "/", "", "main", window, "$0", "@1", "0",
    ];
    format!("\x1e{}\n", fields.join("\x1f"))
}

fn fake_tmux_home(test: &str) -> Option<PathBuf> {
    if is_isolated_child(test) {
        return Some(std::env::current_dir().unwrap());
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    executable(&bin.join("tmux"), FAKE_TMUX);
    executable(&bin.join("claude"), "#!/bin/sh\n");
    fs::write(home.join("prompt"), "work").unwrap();
    let original = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&original)))
            .unwrap();
    run_isolated_test(
        test,
        home,
        &[
            ("PATH", Path::new(&path)),
            ("HOME", home),
            ("XDG_CONFIG_HOME", &home.join("config")),
            ("XDG_STATE_HOME", &home.join("state")),
            ("WORKMUX_BACKEND", Path::new("tmux")),
            ("TMUX", Path::new("")),
            ("TMUX_PANE", Path::new("")),
        ],
    );
    None
}

#[test]
fn a_dispatched_orchestrator_window_is_named_after_its_cycle() {
    const TEST: &str =
        "command::foreman_policy::tests::a_dispatched_orchestrator_window_is_named_after_its_cycle";
    let Some(home) = fake_tmux_home(TEST) else {
        return;
    };
    let host = MuxHost { repo: home.clone() };
    let dispatch = || {
        host.dispatch(
            7,
            &home,
            "loop",
            &home.join("prompt"),
            None,
            &OrchestratorSpec::default(),
        )
        .unwrap()
        .window
    };

    assert_eq!(dispatch(), "orchestrator-foreman-7");

    fs::write(home.join("panes"), pane("%1", "orchestrator-foreman-7")).unwrap();
    assert_eq!(dispatch(), "orchestrator-foreman-7-2");

    let created = fs::read_to_string(home.join("new-windows")).unwrap();
    let names: Vec<_> = created
        .lines()
        .filter_map(|call| call.split_once(" -n ")?.1.split(' ').next())
        .collect();
    assert_eq!(
        names,
        ["orchestrator-foreman-7", "orchestrator-foreman-7-2"]
    );
    println!("{ISOLATED_TEST_CANARY}");
}

#[test]
fn a_server_start_time_is_read_from_the_boot_id() {
    assert_eq!(boot_start_time("1700000000:4242").unwrap(), 1_700_000_000);
    assert_eq!(boot_start_time("1700000000").unwrap(), 1_700_000_000);
    for unreadable in ["", ":4242", "yesterday:4242", "17e8:4242"] {
        assert!(boot_start_time(unreadable).is_err(), "{unreadable:?}");
    }
}

#[test]
fn the_server_start_time_is_read_from_tmux() {
    const TEST: &str = "command::foreman_policy::tests::the_server_start_time_is_read_from_tmux";
    let Some(home) = fake_tmux_home(TEST) else {
        return;
    };
    let host = MuxHost { repo: home.clone() };
    let read = |boot: &str| {
        fs::write(home.join("boot"), boot).unwrap();
        host.server_started_at()
    };

    assert_eq!(read("1700000000:4242\n").unwrap(), 1_700_000_000);
    assert!(read("").is_err());
    assert!(read("yesterday:4242\n").is_err());
    println!("{ISOLATED_TEST_CANARY}");
}

#[test]
fn parse_answer_reads_optional_orchestrator_spec() {
    let with_spec = br#"{"v":1,"action":"dispatch","item":"owner/repo#1","prompt":"go","reason":"board","harness":"claude-code","model":"sonnet","effort":"high"}"#;
    let parsed = parse_answer(with_spec).unwrap();
    assert_eq!(
        parsed.orchestrator_spec(),
        OrchestratorSpec {
            harness: Some("claude-code".into()),
            model: Some("sonnet".into()),
            effort: Some("high".into()),
        }
    );

    let idle_with_spec =
        br#"{"v":1,"action":"idle","reason":"empty","harness":"opencode","model":"zai/glm"}"#;
    assert_eq!(
        parse_answer(idle_with_spec).unwrap().orchestrator_spec(),
        OrchestratorSpec {
            harness: Some("opencode".into()),
            model: Some("zai/glm".into()),
            effort: None,
        }
    );

    let without_spec = br#"{"v":1,"action":"idle","reason":"empty"}"#;
    assert_eq!(
        parse_answer(without_spec).unwrap().orchestrator_spec(),
        OrchestratorSpec::default()
    );
}

#[test]
fn workmux_harness_name_maps_claude_code_alias() {
    assert_eq!(workmux_harness_name("claude-code"), "claude");
    assert_eq!(workmux_harness_name("agy"), "agy");
    assert_eq!(workmux_harness_name("opencode"), "opencode");
}

#[test]
fn dispatched_orchestrator_uses_spec_and_preserves_none_effort() {
    const TEST: &str = "command::foreman_policy::tests::dispatched_orchestrator_uses_spec_and_preserves_none_effort";
    let Some(home) = fake_tmux_home(TEST) else {
        return;
    };
    let bin = home.join("bin");
    executable(&bin.join("agy"), "#!/bin/sh\n");
    executable(&bin.join("opencode"), "#!/bin/sh\n");
    let config_dir = home.join("config/workmux");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.yaml"),
        "orchestrator:\n  default_effort: high\n  harnesses:\n    agy:\n      models: [gemini-helium-high]\n",
    )
    .unwrap();
    let host = MuxHost { repo: home.clone() };

    let claude = host
        .dispatch(
            1,
            &home,
            "loop",
            &home.join("prompt"),
            None,
            &OrchestratorSpec {
                harness: Some("claude-code".into()),
                model: Some("sonnet".into()),
                effort: Some("high".into()),
            },
        )
        .unwrap();
    assert_eq!(claude.harness.as_deref(), Some("claude"));
    assert_eq!(claude.model.as_deref(), Some("sonnet"));
    assert_eq!(claude.effort.as_deref(), Some("high"));

    let agy = host
        .dispatch(
            2,
            &home,
            "loop",
            &home.join("prompt"),
            None,
            &OrchestratorSpec {
                harness: Some("agy".into()),
                model: Some("gemini-helium-high".into()),
                effort: None,
            },
        )
        .unwrap();
    assert_eq!(agy.harness.as_deref(), Some("agy"));
    assert_eq!(agy.model.as_deref(), Some("gemini-helium-high"));
    assert_eq!(agy.effort, None);

    let opencode = host
        .dispatch(
            3,
            &home,
            "loop",
            &home.join("prompt"),
            None,
            &OrchestratorSpec {
                harness: Some("opencode".into()),
                model: Some("zai-coding-plan/glm-5.4".into()),
                effort: None,
            },
        )
        .unwrap();
    assert_eq!(opencode.harness.as_deref(), Some("opencode"));
    assert_eq!(opencode.model.as_deref(), Some("zai-coding-plan/glm-5.4"));
    assert_eq!(opencode.effort, None);
    println!("{ISOLATED_TEST_CANARY}");
}

#[test]
fn an_orchestrator_is_captured_by_its_pane() {
    let orchestrator: InFlight = serde_json::from_value(serde_json::json!({
        "item": "o/r#1",
        "window": "orchestrator-ui",
        "pane_id": "%7",
        "started_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap();
    assert_eq!(capture_target(&orchestrator), "%7");
}
