use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use super::log::{append_row, append_unsequenced_best_effort};
use super::*;

fn sample_event(topic: Topic, kind: &str) -> EventEnvelope {
    EventEnvelope::new(topic, kind, Some("boot-1".into()), json!({ "ok": true }))
}

fn unique_instance_id(label: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("workmux-test-{label}-{}-{nanos}", std::process::id())
}

#[test]
fn jsonl_round_trip_and_topic_file_names() {
    let dir = tempfile::tempdir().unwrap();
    let log = EventLog::new(dir.path(), DEFAULT_MAX_LOG_BYTES);

    let mut event = sample_event(Topic::AgentStatus, "status-changed");
    event.seq = 1;
    log.append(&event).unwrap();

    let mut event2 = sample_event(Topic::AgentStatus, "status-changed");
    event2.seq = 2;
    log.append(&event2).unwrap();

    let path = log.topic_path(Topic::AgentStatus);
    assert!(path.ends_with("events/agent-status.jsonl"));
    assert_eq!(log.max_seq(Topic::AgentStatus), 2);

    let (replayed, resync) = log.replay(Topic::AgentStatus, 0, 10);
    assert!(resync.is_none());
    assert_eq!(replayed, vec![event, event2]);
}

#[test]
fn rotation_and_resync_required() {
    let dir = tempfile::tempdir().unwrap();
    let log = EventLog::new(dir.path(), 350);

    for seq in 1..=10 {
        let mut event = sample_event(Topic::GitPr, "git-updated");
        event.seq = seq;
        log.append(&event).unwrap();
    }

    assert!(log.rotated_path(Topic::GitPr).exists());
    let (replayed, resync) = log.replay(Topic::GitPr, 1, 100);
    assert!(replayed.is_empty());
    match resync {
        Some(ServerMsg::ResyncRequired {
            topic,
            earliest_seq,
        }) => {
            assert_eq!(topic, Topic::GitPr);
            assert!(earliest_seq > 2);
        }
        other => panic!("expected ResyncRequired, got {other:?}"),
    }

    let max = log.max_seq(Topic::GitPr);
    let (tail, resync_tail) = log.replay(Topic::GitPr, max - 1, 100);
    assert!(resync_tail.is_none());
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].seq, max);
}

#[test]
fn row_over_4096_bytes_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let log = EventLog::new(dir.path(), DEFAULT_MAX_LOG_BYTES);

    let oversized = EventEnvelope::new(
        Topic::AgentStatus,
        "big",
        None,
        json!({ "blob": "x".repeat(MAX_ROW_BYTES) }),
    );
    assert!(log.append(&oversized).is_err());
    assert!(!log.topic_path(Topic::AgentStatus).exists());

    let raw_path = dir.path().join("raw.jsonl");
    assert!(append_row(&raw_path, &[b'a'; MAX_ROW_BYTES + 1]).is_err());
    assert!(!raw_path.exists());
}

#[test]
fn concurrent_offline_o_append_rows_stay_whole() {
    let dir = tempfile::tempdir().unwrap();
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..25 {
                    append_unsequenced_best_effort(
                        dir.path(),
                        &sample_event(Topic::AgentStatus, "status-changed"),
                    );
                }
            });
        }
    });

    let path = dir.path().join("events").join("agent-status.jsonl");
    let content = fs::read_to_string(path).unwrap();
    let rows: Vec<EventEnvelope> = content
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 8 * 25);
    assert!(rows.iter().all(|event| event.seq == 0));
}

#[test]
fn socket_path_is_fixed_width_and_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let instance_id = unique_instance_id("perms");
    let sock_path = socket_path(&instance_id);
    let name = sock_path.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("workmux-events-"));
    assert!(name.ends_with(".sock"));
    assert_eq!(name.len(), "workmux-events-".len() + 16 + ".sock".len());

    let long_path = socket_path(&"a".repeat(300));
    assert!(long_path.to_string_lossy().len() < 104);

    let broker = EventBroker::bind(&sock_path, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();
    let mode = fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    drop(broker);
    assert!(!sock_path.exists());
}

#[test]
fn broker_replays_filters_and_streams_live_events() {
    let dir = tempfile::tempdir().unwrap();
    let instance_id = unique_instance_id("replay");
    let sock_path = socket_path(&instance_id);
    let broker = EventBroker::bind(&sock_path, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();

    let seq1 = broker.publish(sample_event(Topic::AgentStatus, "a1"));
    let _seq_other = broker.publish(sample_event(Topic::GitPr, "g1"));
    let seq2 = broker.publish(sample_event(Topic::AgentStatus, "a2"));
    assert_eq!(seq1, 1);
    assert_eq!(seq2, 2);

    let mut since = HashMap::new();
    since.insert(Topic::AgentStatus, 1);
    let mut sub = subscribe(&instance_id, &[Topic::AgentStatus], &since).unwrap();

    match sub.recv_timeout(Duration::from_secs(1)) {
        SubscriptionItem::Event(event) => {
            assert_eq!(event.topic, Topic::AgentStatus);
            assert_eq!(event.seq, 2);
            assert_eq!(event.kind, "a2");
        }
        other => panic!("expected replayed event seq 2, got {other:?}"),
    }

    broker.publish(sample_event(Topic::GitPr, "ignored"));
    broker.publish(sample_event(Topic::AgentStatus, "a3"));

    match sub.recv_timeout(Duration::from_secs(1)) {
        SubscriptionItem::Event(event) => {
            assert_eq!(event.topic, Topic::AgentStatus);
            assert_eq!(event.seq, 3);
            assert_eq!(event.kind, "a3");
        }
        other => panic!("expected live event seq 3, got {other:?}"),
    }
}

#[test]
fn slow_subscriber_is_dropped_without_blocking_publisher() {
    let dir = tempfile::tempdir().unwrap();
    let instance_id = unique_instance_id("slow");
    let sock_path = socket_path(&instance_id);
    let broker = EventBroker::bind(&sock_path, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();

    let _sub = subscribe(&instance_id, &[Topic::AgentStatus], &HashMap::new()).unwrap();
    for _ in 0..200 {
        if broker.subscriber_count() > 0 {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    let start = Instant::now();
    for i in 0..400 {
        let seq = broker.publish(sample_event(Topic::AgentStatus, &format!("e{i}")));
        assert_eq!(seq, i + 1);
    }
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "publisher blocked on slow subscriber"
    );
}

#[test]
fn offline_publish_best_effort_appends_seq_zero() {
    let dir = tempfile::tempdir().unwrap();
    let instance_id = unique_instance_id("offline");
    publish_best_effort(
        &instance_id,
        dir.path(),
        sample_event(Topic::CostsRuns, "status"),
    );

    let path = dir.path().join("events").join("costs-runs.jsonl");
    let content = fs::read_to_string(path).unwrap();
    let event: EventEnvelope = serde_json::from_str(content.trim()).unwrap();
    assert_eq!(event.seq, 0);
    assert_eq!(event.topic, Topic::CostsRuns);
    assert_eq!(event.kind, "status");
}

#[test]
fn ping_pong_uses_length_prefixed_json_framing() {
    let dir = tempfile::tempdir().unwrap();
    let instance_id = unique_instance_id("ping");
    let sock_path = socket_path(&instance_id);
    let _broker = EventBroker::bind(&sock_path, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();

    let mut stream = UnixStream::connect(&sock_path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    write_frame(&mut stream, &ClientMsg::Ping).unwrap();
    let reply: ServerMsg = read_frame(&mut stream).unwrap();
    assert_eq!(reply, ServerMsg::Pong);
}

#[test]
fn legacy_sidebar_socket_path_and_framing_remain_separate() {
    let instance_id = unique_instance_id("legacy");
    let events_sock = socket_path(&instance_id);
    let sidebar_sock = crate::command::sidebar::daemon_socket_path(&instance_id);
    assert_ne!(events_sock, sidebar_sock);
    assert!(
        sidebar_sock
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("workmux-sidebar-")
    );

    let mut buf = Vec::new();
    let payload = serde_json::json!({"ok": true});
    write_frame(&mut buf, &payload).unwrap();
    let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    assert_eq!(len, buf.len() - 4);
    let decoded: serde_json::Value = serde_json::from_slice(&buf[4..]).unwrap();
    assert_eq!(decoded, payload);
}

#[test]
fn dashboard_subscriber_receives_subscribed_topics_and_coalesces_bursts() {
    use crate::command::dashboard::{AppEvent, RefreshBatch, SUBSCRIBED_TOPICS, spawn_subscriber};

    let dir = tempfile::tempdir().unwrap();
    let instance_id = unique_instance_id("dash-sub");
    let sock_path = socket_path(&instance_id);
    let broker = EventBroker::bind(&sock_path, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();

    assert_eq!(
        SUBSCRIBED_TOPICS,
        &[
            Topic::AgentStatus,
            Topic::PaneLifecycle,
            Topic::GitPr,
            Topic::Foreman,
        ]
    );

    let (tx, rx) = std::sync::mpsc::channel();
    let handle = spawn_subscriber(instance_id, tx);

    let connected = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(connected, AppEvent::BrokerConnected));

    broker.publish(sample_event(Topic::CostsRuns, "ignored"));
    broker.publish(sample_event(Topic::AgentStatus, "a1"));
    broker.publish(sample_event(Topic::AgentStatus, "a2"));
    broker.publish(sample_event(Topic::PaneLifecycle, "exit"));
    broker.publish(sample_event(Topic::GitPr, "git"));
    broker.publish(sample_event(Topic::Foreman, "done"));

    let mut received_topics = Vec::new();
    let mut batch = RefreshBatch::default();
    let deadline = Instant::now() + Duration::from_secs(2);
    while received_topics.len() < 5 && Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(AppEvent::BrokerEvent(event)) => {
                received_topics.push(event.topic);
                batch.record_event(event.topic);
            }
            Ok(other) => panic!(
                "unexpected dashboard event: {}",
                std::any::type_name_of_val(&other)
            ),
            Err(_) => {}
        }
    }
    drop(handle);

    assert_eq!(
        received_topics,
        vec![
            Topic::AgentStatus,
            Topic::AgentStatus,
            Topic::PaneLifecycle,
            Topic::GitPr,
            Topic::Foreman,
        ]
    );
    assert!(!batch.resync);
    assert_eq!(batch.topics.len(), 4);
    assert!(batch.needs_agents());
    assert!(batch.needs_worktrees());
    assert!(batch.needs_git_pr());
    assert!(batch.needs_foreman());
    assert!(batch.take().topics.len() == 4);
    assert!(batch.is_empty());
}

#[test]
fn dashboard_subscriber_backoff_logs_once_and_resync_advances_cursor() {
    use crate::command::dashboard::{
        INITIAL_RECONNECT_BACKOFF, MAX_RECONNECT_BACKOFF, RefreshBatch,
        SAFETY_NET_REFRESH_INTERVAL, SubscriberState, next_backoff,
    };

    assert!(SAFETY_NET_REFRESH_INTERVAL >= Duration::from_secs(30));

    let mut state = SubscriberState::default();
    assert!(!state.is_connected());

    let (d1, log1) = state.on_disconnect();
    let (d2, log2) = state.on_disconnect();
    assert_eq!(d1, INITIAL_RECONNECT_BACKOFF);
    assert_eq!(d2, Duration::from_millis(500));
    assert!(log1, "first disconnect logs once");
    assert!(!log2, "subsequent retries stay silent");

    let mut b = INITIAL_RECONNECT_BACKOFF;
    for _ in 0..10 {
        b = next_backoff(b);
    }
    assert_eq!(b, MAX_RECONNECT_BACKOFF);

    state.on_connected();
    assert!(state.is_connected());
    let mut e1 = sample_event(Topic::AgentStatus, "a1");
    e1.seq = 5;
    state.on_event(&e1);
    assert_eq!(state.since().get(&Topic::AgentStatus), Some(&5));

    let (d_reset, log_after_reconnect) = state.on_disconnect();
    assert_eq!(d_reset, INITIAL_RECONNECT_BACKOFF);
    assert!(log_after_reconnect, "new disconnect cycle logs once");

    state.on_resync_required(Topic::GitPr, 12);
    assert_eq!(state.since().get(&Topic::GitPr), Some(&11));

    let mut batch = RefreshBatch::default();
    batch.record_resync();
    assert!(batch.take().resync);
    assert!(batch.is_empty());
}

#[test]
fn dashboard_subscriber_resubscribes_with_since_after_broker_restart() {
    use crate::command::dashboard::{AppEvent, spawn_subscriber};

    let dir = tempfile::tempdir().unwrap();
    let instance_id = unique_instance_id("dash-restart");
    let sock_path = socket_path(&instance_id);
    let broker = EventBroker::bind(&sock_path, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();

    let (tx, rx) = std::sync::mpsc::channel();
    let handle = spawn_subscriber(instance_id, tx);

    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        AppEvent::BrokerConnected
    ));

    let seq1 = broker.publish(sample_event(Topic::AgentStatus, "before-drop"));
    assert_eq!(seq1, 1);
    match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
        AppEvent::BrokerEvent(ev) => assert_eq!(ev.seq, 1),
        _ => panic!("expected BrokerEvent seq 1"),
    }

    drop(broker);
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        AppEvent::BrokerDisconnected
    ));

    let broker2 = EventBroker::bind(&sock_path, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();
    let seq2 = broker2.publish(sample_event(Topic::AgentStatus, "after-restart"));
    assert_eq!(seq2, 2);

    let mut reconnected = false;
    let mut replayed_seq2 = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while !(reconnected && replayed_seq2) && Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(AppEvent::BrokerConnected) => reconnected = true,
            Ok(AppEvent::BrokerEvent(ev)) => {
                assert_ne!(ev.seq, 1, "must not replay already-seen seq 1");
                if ev.seq == 2 {
                    replayed_seq2 = true;
                }
            }
            Ok(AppEvent::BrokerDisconnected) | Err(_) => {}
            Ok(AppEvent::BrokerResyncRequired) => {
                panic!("unexpected resync on small log");
            }
            Ok(_) => {}
        }
    }
    drop(handle);

    assert!(
        reconnected,
        "subscriber should reconnect after broker restart"
    );
    assert!(
        replayed_seq2,
        "subscriber should receive seq 2 via since replay"
    );
}

#[test]
fn read_all_includes_offline_seq_zero_and_rotated_events() {
    let dir = tempfile::tempdir().unwrap();
    let log = EventLog::new(dir.path(), 400);
    let mut seq1 = sample_event(Topic::PaneLifecycle, "pane-exited");
    seq1.seq = 1;
    let mut seq2 = sample_event(Topic::PaneLifecycle, "pane-killed");
    seq2.seq = 2;
    let offline = sample_event(Topic::PaneLifecycle, "session-closed");

    log.append(&seq1).unwrap();
    log.append(&seq2).unwrap();
    append_unsequenced_best_effort(dir.path(), &offline);

    let (replayed, _) = log.replay(Topic::PaneLifecycle, 0, 100);
    assert_eq!(replayed.len(), 2);
    assert!(replayed.iter().all(|event| event.seq > 0));

    let all = log.read_all(Topic::PaneLifecycle);
    let kinds: Vec<&str> = all.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(kinds, vec!["pane-exited", "pane-killed", "session-closed"]);
}

#[test]
fn ping_returns_true_for_live_broker_and_false_for_missing_or_stale_socket() {
    let dir = tempfile::tempdir().unwrap();
    let live_id = unique_instance_id("ping-live");
    let live_sock = socket_path(&live_id);
    assert!(!ping(&live_id));

    let broker = EventBroker::bind(&live_sock, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();
    assert!(ping(&live_id));
    drop(broker);
    assert!(!ping(&live_id));

    let stale_id = unique_instance_id("ping-stale");
    let stale_sock = socket_path(&stale_id);
    let listener = std::os::unix::net::UnixListener::bind(&stale_sock).unwrap();
    drop(listener);
    assert!(stale_sock.exists());
    assert!(!ping(&stale_id));
    let _ = fs::remove_file(&stale_sock);
}

fn wait_for_subscribers(broker: &EventBroker, count: usize) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    (0..).take_while(|_| Instant::now() < deadline).any(|_| {
        thread::sleep(Duration::from_millis(10));
        broker.subscriber_count() == count
    })
}

#[test]
fn disconnected_subscriber_is_released_without_an_event() {
    let dir = tempfile::tempdir().unwrap();
    let instance_id = unique_instance_id("closed-peer");
    let broker = EventBroker::bind(
        &socket_path(&instance_id),
        dir.path(),
        DEFAULT_MAX_LOG_BYTES,
    )
    .unwrap();
    let sub = subscribe(&instance_id, &[Topic::AgentStatus], &HashMap::new()).unwrap();
    assert!(wait_for_subscribers(&broker, 1));

    drop(sub);

    assert!(wait_for_subscribers(&broker, 0));
}

#[test]
fn broker_binds_over_a_stale_socket() {
    let dir = tempfile::tempdir().unwrap();
    let instance_id = unique_instance_id("stale");
    let sock_path = socket_path(&instance_id);
    drop(EventBroker::bind(&sock_path, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap());
    drop(std::os::unix::net::UnixListener::bind(&sock_path).unwrap());
    assert!(sock_path.exists());

    let _broker = EventBroker::bind(&sock_path, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();

    assert!(ping(&instance_id));
}

#[test]
fn a_broker_does_not_serve_another_instance() {
    let dir = tempfile::tempdir().unwrap();
    let served = unique_instance_id("served");
    let other = unique_instance_id("other");
    let _broker =
        EventBroker::bind(&socket_path(&served), dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();

    assert!(ping(&served));
    assert!(!ping(&other));
}

const TMPDIR_ROLE_ENV: &str = "WORKMUX_EVENTS_TEST_ROLE";
const TMPDIR_INSTANCE_ENV: &str = "WORKMUX_EVENTS_TEST_INSTANCE";
const TMPDIR_PUBLISHER_ENV: &str = "WORKMUX_EVENTS_TEST_PUBLISHER_TMPDIR";

fn assert_role_ran(command: &mut Command) {
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn role_process(role: &str, tmpdir: &std::path::Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "events::tests::status_reaches_a_subscriber_across_tmpdirs",
            "--exact",
            "--nocapture",
        ])
        .env(TMPDIR_ROLE_ENV, role)
        .env("TMPDIR", tmpdir);
    command
}

fn run_subscriber_role() {
    let instance_id = std::env::var(TMPDIR_INSTANCE_ENV).unwrap();
    let state_base = crate::xdg::state_dir().unwrap();
    let broker = EventBroker::bind(
        &socket_path(&instance_id),
        &state_base,
        DEFAULT_MAX_LOG_BYTES,
    )
    .unwrap();
    let mut sub = subscribe(&instance_id, &[Topic::AgentStatus], &HashMap::new()).unwrap();

    let publisher_tmpdir = std::env::var_os(TMPDIR_PUBLISHER_ENV).unwrap();
    assert_role_ran(&mut role_process("publisher", publisher_tmpdir.as_ref()));

    match sub.recv_timeout(Duration::from_secs(2)) {
        SubscriptionItem::Event(event) => assert!(event.seq > 0),
        other => panic!("expected a published agent status, got {other:?}"),
    }
    drop(broker);
    fs::remove_dir_all(crate::xdg::runtime_dir()).unwrap();
}

#[test]
fn status_reaches_a_subscriber_across_tmpdirs() {
    match std::env::var(TMPDIR_ROLE_ENV).as_deref() {
        Ok("subscriber") => return run_subscriber_role(),
        Ok("publisher") => {
            return publish_best_effort(
                &std::env::var(TMPDIR_INSTANCE_ENV).unwrap(),
                &crate::xdg::state_dir().unwrap(),
                sample_event(Topic::AgentStatus, "status-changed"),
            );
        }
        _ => {}
    }
    let state = tempfile::tempdir().unwrap();
    let broker_tmpdir = tempfile::tempdir_in("/tmp").unwrap();
    let publisher_tmpdir = tempfile::tempdir_in("/tmp").unwrap();

    assert_role_ran(
        role_process("subscriber", broker_tmpdir.path())
            .env("XDG_STATE_HOME", state.path())
            .env(TMPDIR_INSTANCE_ENV, unique_instance_id("tmpdir"))
            .env(TMPDIR_PUBLISHER_ENV, publisher_tmpdir.path()),
    );
}
