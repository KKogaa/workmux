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
        host.dispatch(7, &home, "loop", &home.join("prompt"), None)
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
