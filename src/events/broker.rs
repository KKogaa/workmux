use std::collections::{HashMap, HashSet};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use tracing::warn;

use super::log::EventLog;
use super::types::{
    ClientMsg, EventEnvelope, ServerMsg, Topic, read_frame, stream_is_connected, write_frame,
};

const SUBSCRIBER_QUEUE_CAP: usize = 256;
const REPLAY_LIMIT: usize = 1024;
const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(2);
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_millis(250);

struct Subscriber {
    topics: HashSet<Topic>,
    tx: mpsc::SyncSender<ServerMsg>,
}

struct BrokerState {
    log: EventLog,
    next_seq: HashMap<Topic, u64>,
    subscribers: Vec<Subscriber>,
}

struct SubscriberGuard(Arc<AtomicUsize>);

impl Drop for SubscriberGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct EventBroker {
    state: Arc<Mutex<BrokerState>>,
    sock_path: PathBuf,
    shutdown: Arc<AtomicBool>,
    active_subscribers: Arc<AtomicUsize>,
    accept_thread: Option<thread::JoinHandle<()>>,
}

impl EventBroker {
    pub fn bind(sock_path: &Path, state_base: &Path, max_log_bytes: u64) -> io::Result<Self> {
        crate::xdg::ensure_runtime_dir().map_err(io::Error::other)?;
        let _ = std::fs::remove_file(sock_path);
        let listener = UnixListener::bind(sock_path)?;
        std::fs::set_permissions(sock_path, std::fs::Permissions::from_mode(0o600))?;

        let log = EventLog::new(state_base, max_log_bytes);
        let mut next_seq = HashMap::new();
        for &topic in Topic::ALL {
            next_seq.insert(topic, log.max_seq(topic).saturating_add(1));
        }
        let state = Arc::new(Mutex::new(BrokerState {
            log,
            next_seq,
            subscribers: Vec::new(),
        }));
        let shutdown = Arc::new(AtomicBool::new(false));
        let active_subscribers = Arc::new(AtomicUsize::new(0));
        let accept_state = state.clone();
        let accept_shutdown = shutdown.clone();
        let accept_subs = active_subscribers.clone();
        let accept_thread = thread::spawn(move || {
            for incoming in listener.incoming() {
                if accept_shutdown.load(Ordering::Relaxed) {
                    break;
                }
                let stream = match incoming {
                    Ok(stream) => stream,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        warn!(%error, "event broker accept failed");
                        break;
                    }
                };
                let client_state = accept_state.clone();
                let client_shutdown = accept_shutdown.clone();
                let client_subs = accept_subs.clone();
                thread::spawn(move || {
                    handle_client(stream, client_state, client_shutdown, client_subs)
                });
            }
        });

        Ok(Self {
            state,
            sock_path: sock_path.to_path_buf(),
            shutdown,
            active_subscribers,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn publish(&self, event: EventEnvelope) -> u64 {
        publish_to_state(&self.state, event)
    }

    pub fn subscriber_count(&self) -> usize {
        self.active_subscribers.load(Ordering::Relaxed)
    }
}

impl Drop for EventBroker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = UnixStream::connect(&self.sock_path);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.sock_path);
    }
}

fn publish_to_state(state: &Arc<Mutex<BrokerState>>, mut event: EventEnvelope) -> u64 {
    let Ok(mut guard) = state.lock() else {
        return 0;
    };
    let seq = *guard.next_seq.entry(event.topic).or_insert(1);
    guard.next_seq.insert(event.topic, seq.saturating_add(1));
    event.seq = seq;

    if let Err(error) = guard.log.append(&event) {
        warn!(
            topic = event.topic.as_str(),
            seq,
            error = format!("{error:#}"),
            "failed to persist event"
        );
    }

    let topic = event.topic;
    let msg = ServerMsg::Event { event };
    guard.subscribers.retain(|sub| {
        if !sub.topics.contains(&topic) {
            return true;
        }
        match sub.tx.try_send(msg.clone()) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) => {
                warn!(
                    topic = topic.as_str(),
                    "dropping slow event subscriber (queue full)"
                );
                false
            }
            Err(mpsc::TrySendError::Disconnected(_)) => false,
        }
    });
    seq
}

fn handle_client(
    mut stream: UnixStream,
    state: Arc<Mutex<BrokerState>>,
    shutdown: Arc<AtomicBool>,
    active_subscribers: Arc<AtomicUsize>,
) {
    let _ = stream.set_read_timeout(Some(CLIENT_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CLIENT_WRITE_TIMEOUT));

    let msg: ClientMsg = match read_frame(&mut stream) {
        Ok(msg) => msg,
        Err(_) => return,
    };

    match msg {
        ClientMsg::Ping => {
            let _ = write_frame(&mut stream, &ServerMsg::Pong);
        }
        ClientMsg::Publish { event } => {
            publish_to_state(&state, event);
        }
        ClientMsg::Subscribe { topics, since } => {
            active_subscribers.fetch_add(1, Ordering::Relaxed);
            let _guard = SubscriberGuard(active_subscribers);
            handle_subscribe(stream, state, shutdown, topics, since);
        }
    }
}

fn handle_subscribe(
    mut stream: UnixStream,
    state: Arc<Mutex<BrokerState>>,
    shutdown: Arc<AtomicBool>,
    topics: Vec<Topic>,
    since: HashMap<Topic, u64>,
) {
    let topic_set: HashSet<Topic> = topics.iter().copied().collect();
    let (tx, rx) = mpsc::sync_channel::<ServerMsg>(SUBSCRIBER_QUEUE_CAP);

    let backlog = {
        let Ok(mut guard) = state.lock() else {
            return;
        };
        let mut items = Vec::new();
        for topic in &topics {
            let since_seq = since.get(topic).copied().unwrap_or(0);
            let (events, resync) = guard.log.replay(*topic, since_seq, REPLAY_LIMIT);
            if let Some(resync_msg) = resync {
                items.push(resync_msg);
            } else {
                items.extend(events.into_iter().map(|event| ServerMsg::Event { event }));
            }
        }
        guard.subscribers.push(Subscriber {
            topics: topic_set,
            tx,
        });
        items
    };

    for msg in backlog {
        if write_frame(&mut stream, &msg).is_err() {
            return;
        }
    }

    loop {
        if shutdown.load(Ordering::Relaxed) || !stream_is_connected(&stream) {
            return;
        }
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(msg) => {
                if write_frame(&mut stream, &msg).is_err() {
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}
