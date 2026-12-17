use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::*;
use crate::test_support::{ISOLATED_TEST_CANARY, is_isolated_child, run_isolated_test};

const FAKE_TMUX: &str = r#"#!/bin/sh
case "$1" in
  list-panes) cat "$HOME/panes" 2>/dev/null ;;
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

#[test]
fn a_dispatched_orchestrator_window_is_named_after_its_cycle() {
    const TEST: &str =
        "command::foreman_policy::tests::a_dispatched_orchestrator_window_is_named_after_its_cycle";
    if !is_isolated_child(TEST) {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let bin = home.join("bin");
        fs::create_dir(&bin).unwrap();
        executable(&bin.join("tmux"), FAKE_TMUX);
        executable(&bin.join("claude"), "#!/bin/sh\n");
        fs::write(home.join("prompt"), "work").unwrap();
        let path = std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
            .unwrap();
        run_isolated_test(
            TEST,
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
        return;
    }
    let home = std::env::current_dir().unwrap();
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
