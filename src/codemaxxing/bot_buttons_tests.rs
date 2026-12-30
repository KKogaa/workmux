use std::cell::Cell;

use super::*;
use crate::multiplexer::types::LivePaneInfo;
use crate::workflow::create::tests::TestMux;

fn presses(text: &str) -> bool {
    presses_keys(text, Path::new("/work"), || Tmux {
        server: PathBuf::from("/tmp/tmux-1000/main"),
        free_panes: HashSet::from(["%5".to_string()]),
    })
}

#[test]
fn keys_for_the_persons_tmux_are_pressed_by_nobody_else() {
    [
        "tmux send-keys -t %9 a",
        "tmux send-keys a",
        "tmux send -t %9 y Enter",
        "tmux send-k -t%9 a",
        "tmux send-keys -t main:1.0 a",
        "tmux send-keys -t \"$PANE\" a",
        "tmux send-keys -t %5$REST a",
        "tmux send-keys -t %5$(echo 1) a",
        "tmux send-keys -t %5 -t %9 a",
        "tmux send-keys -K -t %5 a",
        "tmux send-keys -t %5 -K -c /dev/pts/3 a",
        "tmux -L my-test send-keys -K a",
        "tmux paste-buffer -t %9",
        "tmux pasteb -t %9",
        "tmux set-buffer a \\; paste-buffer -t %9",
        "tmux set-buffer 'a;' paste-buffer -t %9",
        "tmux pipe-pane -I -t %9 'echo a'",
        "tmux bind-key x send -t %9 a",
        "tmux if-shell true 'send-keys -t %9 a'",
        "tmux run-shell 'tmux send-keys -t %9 a'",
        "tmux new-window 'tmux send-keys -t %9 a'",
        "echo 'send-keys -t %9 a' | tmux -C attach",
        "/usr/bin/tmux send-keys -t %9 a",
        "TMUX= tmux send-keys -t %9 a",
        "env -u TMUX tmux send-keys -t %9 a",
        "sleep 1; tmux send-keys -t %9 a",
        "(tmux send-keys -t %9 a) &",
        "bash -c 'tmux send-keys -t %9 a'",
        "for key in a b; do tmux send-keys -t %9 $key; done",
        "tmux -L main send-keys a",
        "tmux -L default send-keys a",
        "tmux -Lmain send-keys a",
        "tmux -S /tmp/tmux-1000/main send-keys a",
        "tmux -L \"$NAME\" send-keys a",
        "tmux -L mai$(echo n) send-keys a",
        "tmux -L my-test -S /tmp/tmux-1000/main send-keys a",
        "tmux -L my-test send-keys 'tmux -L main send-keys a' Enter",
        "tmux -L my-test ls; tmux send-keys a",
        "tmux send-keys -t %5 'tmux send-keys -t %9 a' Enter",
        "tmux send-keys -t %5 'cd /work && tmux send-keys -t %9 a' Enter",
        "tmux send-keys -t %5 'tmux -L main send-keys a' Enter",
        "`which tmux` send-keys -t %9 a",
        "$(which tmux) send-keys -t %9 a",
        "\"$(command -v tmux)\" send-keys -t %9 a",
        "bash -c '$(command -v tmux) send-keys -t %9 a'",
        "T=tmux; $T send-keys -t %9 a",
        "bash -c 'T=tmux; $T send-keys -t %9 a'",
    ]
    .iter()
    .for_each(|text| assert!(presses(text), "{text}"));
}

#[test]
fn a_named_free_pane_and_a_private_server_can_be_typed_in() {
    [
        "tmux send-keys -t %5 'cargo test' Enter",
        "tmux send-keys -t%5 -l 'a b'",
        "tmux send-keys -t %5 'tmux -L my-test send-keys a' Enter",
        "python3 - <<'EOF'\npath = \"x\"\nEOF",
        "sed -n 1,5p f && patch -p1 < x.diff",
        "bash -c 'pass show mail'",
        "awk '{print $1}' f | paste -sd,",
        "for f in *.md; do pandoc $f; done",
        "bash -c 'tmux list-panes; patch -p1 < x.diff'",
        "tmux paste-buffer -d -t '%5'",
        "$(which tmux) -L my-test send-keys a",
        "$CLI send fix-login 'go on'",
        "tmux -L my-test send-keys -t main 'ls' Enter",
        "tmux -Lmy-test send-keys a",
        "tmux -f /dev/null -S /tmp/mine/socket send-keys \"$KEY\"",
        "env -u TMUX tmux -L my-test -f /dev/null send-keys a",
        "env -u TMUX tmux -L my-test new-session -d 'sleep 9' \\; send-keys a",
        "tmux list-panes -a",
        "tmux capture-pane -p -t %9",
        "tmux pipe-pane -o -t %9 'cat >> log'",
        "tmux new-window 'claude \"send the report\"'",
        "rg send-keys src/tmux",
        "git commit -m 'Stop tmux send-keys -t %9'",
        "cat > notes.md <<'EOF'\ntmux send-keys -t %9 a\nEOF",
        "workmux send fix-login 'use tmux send-keys'",
    ]
    .iter()
    .for_each(|text| assert!(!presses(text), "{text}"));
}

#[test]
fn a_link_to_the_persons_server_is_not_private() {
    let temp = tempfile::tempdir().unwrap();
    let server = temp.path().join("main");
    std::fs::write(&server, "").unwrap();
    std::os::unix::fs::symlink(&server, temp.path().join("mine")).unwrap();
    let presses = |text: &str| {
        presses_keys(text, temp.path(), || Tmux {
            server: server.clone(),
            free_panes: HashSet::new(),
        })
    };
    assert!(presses("tmux -S mine send-keys a"));
    assert!(!presses("tmux -S other send-keys a"));
}

#[test]
fn tmux_is_asked_only_about_a_command_that_presses_keys() {
    let reads = Cell::new(0);
    let read = || {
        reads.set(reads.get() + 1);
        Tmux {
            server: PathBuf::from("main"),
            free_panes: HashSet::new(),
        }
    };
    for text in ["cargo test", "tmux list-panes", "tmux capture-pane -p"] {
        assert!(!presses_keys(text, Path::new("/work"), read));
    }
    assert_eq!(reads.get(), 0);
    assert!(presses_keys("tmux send-keys a", Path::new("/work"), read));
    assert_eq!(reads.get(), 1);
}

#[test]
fn a_chat_and_a_pane_that_runs_workmux_are_never_free() {
    let mux = TestMux::default();
    let running = |command: Option<&str>| LivePaneInfo {
        pid: None,
        current_command: command.map(str::to_string),
        working_dir: PathBuf::from("/work"),
        title: None,
        session: None,
        window: None,
        session_id: None,
        window_id: None,
        window_index: None,
    };
    mux.live_panes.lock().unwrap().extend([
        ("%1".to_string(), running(Some("claude"))),
        ("%2".to_string(), running(Some("workmux"))),
        ("%3".to_string(), running(Some("tmux"))),
        ("%4".to_string(), running(None)),
        ("%5".to_string(), running(Some("zsh"))),
    ]);
    mux.set_pane_bot_chat("%1", "abc123", None).unwrap();
    assert_eq!(
        Tmux::read(&mux).free_panes,
        HashSet::from(["%5".to_string()])
    );
}

#[test]
fn only_stop_and_the_plain_status_of_the_web_panel_are_open() {
    [
        "workmux web",
        "workmux web --detach",
        "workmux web --toggle --port 80",
        "workmux web status --qr",
        "workmux web status --json --qr",
        "workmux _web-serve --port 80",
        "./target/debug/workmux web",
        "bash -c 'workmux web status --qr'",
        "(workmux web &)",
    ]
    .iter()
    .for_each(|text| assert!(opens_web_panel(text), "{text}"));
    [
        "workmux web stop",
        "workmux web status",
        "workmux web status --json",
        "workmux web --help",
        "workmux list",
        "workmux add web",
        "git commit -m 'Open workmux web'",
        "(git commit -m 'Open workmux web')",
    ]
    .iter()
    .for_each(|text| assert!(!opens_web_panel(text), "{text}"));
}
