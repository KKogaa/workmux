use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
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
    let deadline = Instant::now() + Duration::from_secs(1);
    while broker.subscriber_count() == 0 && Instant::now() < deadline {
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
