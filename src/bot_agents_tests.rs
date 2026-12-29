use serde_json::json;

use super::*;
use crate::events::Topic;

const PANE: &str = "%3";
const SET: u64 = 100;

struct Fx {
    dir: tempfile::TempDir,
    seen: Observed,
    watch: Watch,
}

impl Fx {
    fn new() -> Self {
        let seen = Observed {
            boot: "boot".to_string(),
            saved: Vec::new(),
            panes: HashMap::new(),
            statuses: Vec::new(),
            lifecycle: Vec::new(),
            tags: HashMap::new(),
        };
        let mut fx = Self {
            dir: tempfile::tempdir().unwrap(),
            seen,
            watch: Watch::default(),
        };
        fx.save("working", SET);
        fx.foreground("claude", 1);
        fx
    }

    fn save(&mut self, status: &str, at: u64) {
        let state = json!({
            "pane_key": {"backend": "tmux", "instance": "test", "pane_id": PANE},
            "workdir": self.dir.path(), "status": status, "status_ts": at, "pane_title": null,
            "pane_pid": 1, "command": "claude", "updated_ts": at, "boot_id": "boot",
            "label": "fixer"
        });
        self.seen.saved = vec![serde_json::from_value(state).unwrap()];
    }

    fn foreground(&mut self, command: &str, pid: u32) {
        let live = LivePaneInfo {
            pid: Some(pid),
            current_command: Some(command.to_string()),
            working_dir: self.dir.path().to_path_buf(),
            title: None,
            session: None,
            window: None,
            session_id: None,
            window_id: None,
            window_index: None,
        };
        self.seen.panes.insert(PANE.to_string(), live);
    }

    fn exit_event(&mut self, kind: &str) {
        let payload = json!({"pane_id": PANE});
        self.seen.lifecycle = vec![event(Topic::PaneLifecycle, kind, payload)];
    }

    fn look(&mut self, now: u64) -> Vec<(Reason, String)> {
        let lookup = Lookup {
            project: &|dir| Some(dir.to_path_buf()),
            owner: &|_| None,
        };
        self.watch.observe(&self.seen, SET, now, &lookup);
        let stops = self.watch.stops().iter();
        stops.map(|stop| (stop.reason, stop.name.clone())).collect()
    }

    fn settle(&mut self) -> Vec<(Reason, String)> {
        self.look(200);
        self.look(200 + CONFIRM_SECS)
    }

    fn restart_loop(&mut self) {
        let saved = serde_json::to_string(&self.watch).unwrap();
        self.watch = serde_json::from_str(&saved).unwrap();
    }
}

fn event(topic: Topic, kind: &str, payload: serde_json::Value) -> EventEnvelope {
    let mut event = EventEnvelope::new(topic, kind, Some("boot".to_string()), payload);
    event.ts = "1970-01-01T00:02:30Z".to_string();
    event
}

fn exited() -> Vec<(Reason, String)> {
    vec![(Reason::Exited, "fixer".to_string())]
}

#[test]
fn a_usage_limit_is_recorded_once_across_restarts() {
    let mut fx = Fx::new();
    fx.save("check", SET + 1);
    let limit = vec![(Reason::UsageLimit, "fixer".to_string())];

    assert_eq!(fx.look(150), limit);
    fx.restart_loop();
    fx.foreground("zsh", 1);

    assert_eq!(fx.settle(), limit);
}

#[test]
fn a_shell_left_where_a_working_or_waiting_agent_ran_is_an_exit() {
    for status in ["working", "waiting"] {
        let mut fx = Fx::new();
        fx.save(status, SET);
        fx.look(150);
        fx.foreground("zsh", 1);

        assert_eq!(fx.look(200), []);
        fx.restart_loop();

        assert_eq!(fx.look(200 + CONFIRM_SECS), exited());
    }
}

#[test]
fn an_agent_that_was_running_is_watched_even_if_it_started_before_the_trigger() {
    let mut fx = Fx::new();
    fx.save("working", SET - 50);
    fx.look(150);
    fx.foreground("zsh", 1);

    assert_eq!(fx.settle(), exited());
}

#[test]
fn an_agent_already_gone_when_the_trigger_was_set_is_not_reported() {
    let mut fx = Fx::new();
    fx.save("working", SET - 50);
    fx.foreground("zsh", 1);

    assert_eq!(fx.settle(), []);
}

#[test]
fn a_finished_agent_that_exits_is_not_reported() {
    let mut fx = Fx::new();
    fx.look(150);
    fx.save("done", SET + 1);
    fx.foreground("zsh", 1);

    assert_eq!(fx.settle(), []);
}

#[test]
fn a_pane_that_disappears_without_an_exit_event_was_closed() {
    let mut fx = Fx::new();
    fx.look(150);
    fx.seen.panes.clear();
    fx.exit_event("pane-killed");

    assert_eq!(fx.settle(), []);
}

#[test]
fn a_pane_that_exited_by_itself_is_reported_after_its_saved_state_is_gone() {
    for kind in ["pane-exited", "pane-died"] {
        let mut fx = Fx::new();
        fx.look(150);
        fx.seen.saved.clear();
        fx.seen.panes.clear();
        fx.exit_event(kind);

        assert_eq!(fx.settle(), exited(), "{kind}");
    }
}

#[test]
fn a_removed_worktree_is_not_an_exit() {
    let mut fx = Fx::new();
    fx.look(150);
    fx.foreground("zsh", 1);
    std::fs::remove_dir(fx.dir.path()).unwrap();

    assert_eq!(fx.settle(), []);
}

#[test]
fn a_new_server_or_a_respawned_pane_reports_nothing() {
    let mut fx = Fx::new();
    fx.look(150);
    fx.seen.boot = "next".to_string();
    fx.foreground("zsh", 1);
    assert_eq!(fx.settle(), []);

    let mut fx = Fx::new();
    fx.look(150);
    fx.foreground("zsh", 2);
    assert_eq!(fx.settle(), []);
}

#[test]
fn a_status_event_stands_in_for_state_that_was_never_read() {
    let mut fx = Fx::new();
    fx.seen.saved.clear();
    let payload = json!({
        "pane_key": {"backend": "tmux", "instance": "test", "pane_id": PANE},
        "status": "check", "previous": "working", "token": "t",
        "workdir": fx.dir.path(), "label": "fixer",
        "agent_kind": null, "waiting_reason": null
    });
    fx.seen.statuses = vec![event(Topic::AgentStatus, "changed", payload)];

    assert_eq!(fx.look(200), [(Reason::UsageLimit, "fixer".to_string())]);
}

#[test]
fn the_bot_mark_on_the_pane_names_the_owner_when_no_state_does() {
    let mut fx = Fx::new();
    fx.save("check", SET);
    let owner = BotOwner::decode("bot:direct:w1").unwrap();
    fx.seen.tags.insert(PANE.to_string(), owner.clone());

    fx.look(200);

    assert_eq!(fx.watch.stops()[0].owner, Some(owner));
}

fn status_event(fx: &Fx, status: &str) -> EventEnvelope {
    let payload = json!({
        "pane_key": {"backend": "tmux", "instance": "test", "pane_id": PANE},
        "status": status, "previous": null, "token": "t",
        "workdir": fx.dir.path(), "label": "fixer",
        "agent_kind": null, "waiting_reason": null
    });
    event(Topic::AgentStatus, "changed", payload)
}

#[test]
fn a_new_agent_in_a_reused_pane_is_reported_under_its_own_folder() {
    let mut fx = Fx::new();
    fx.look(150);
    fx.save("done", SET + 1);
    fx.look(160);
    let next = tempfile::tempdir().unwrap();
    let old = std::mem::replace(&mut fx.dir, next);
    fx.save("working", SET + 2);
    fx.look(170);
    fx.foreground("zsh", 1);
    fx.settle();

    assert_eq!(fx.watch.stops()[0].dir, fx.dir.path());
    assert_ne!(fx.watch.stops()[0].dir, old.path());
}

#[test]
fn a_status_event_timed_after_the_saved_state_is_the_same_stop() {
    let mut fx = Fx::new();
    fx.save("check", SET + 1);
    fx.look(150);
    fx.seen.saved.clear();
    fx.seen.statuses = vec![status_event(&fx, "check")];

    assert_eq!(fx.look(200).len(), 1);
}

#[test]
fn a_remote_agent_is_not_an_exit_even_once_only_events_know_it() {
    let mut fx = Fx::new();
    fx.seen.saved[0].remote = Some(
        serde_json::from_value(json!({"remote": "box", "ws_id": "w", "ex_id": "e", "pane": 1}))
            .unwrap(),
    );
    fx.look(150);
    fx.seen.saved.clear();
    fx.seen.statuses = vec![status_event(&fx, "waiting")];
    fx.foreground("zsh", 1);

    assert_eq!(fx.settle(), []);
}

#[test]
fn forgotten_agents_do_not_report_an_exit_from_before() {
    let mut fx = Fx::new();
    fx.look(150);
    fx.watch.forget_agents();
    fx.seen.saved.clear();
    fx.seen.panes.clear();
    fx.seen.statuses = vec![status_event(&fx, "working")];
    fx.exit_event("pane-exited");
    let lookup = Lookup {
        project: &|_| None,
        owner: &|_| None,
    };

    fx.watch.observe(&fx.seen, 200, 300, &lookup);
    fx.watch.observe(&fx.seen, 200, 300 + CONFIRM_SECS, &lookup);

    assert_eq!(fx.watch.stops(), []);
}
