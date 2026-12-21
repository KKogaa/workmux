use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use tracing::warn;

use crate::events::{EventEnvelope, Subscription, SubscriptionItem, Topic, subscribe};

use super::app::AppEvent;

pub(crate) const SUBSCRIBED_TOPICS: &[Topic] = &[
    Topic::AgentStatus,
    Topic::PaneLifecycle,
    Topic::GitPr,
    Topic::Foreman,
];
pub(crate) const INITIAL_RECONNECT_BACKOFF: Duration = Duration::from_millis(250);
pub(crate) const MAX_RECONNECT_BACKOFF: Duration = Duration::from_secs(30);
pub(crate) const SAFETY_NET_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

const RECV_POLL_TIMEOUT: Duration = Duration::from_millis(250);
const SLEEP_SLICE: Duration = Duration::from_millis(50);

pub(crate) fn next_backoff(current: Duration) -> Duration {
    current.saturating_mul(2).min(MAX_RECONNECT_BACKOFF)
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct RefreshBatch {
    pub resync: bool,
    pub topics: HashSet<Topic>,
}

impl RefreshBatch {
    pub fn record_event(&mut self, topic: Topic) {
        self.topics.insert(topic);
    }

    pub fn record_resync(&mut self) {
        self.resync = true;
    }

    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }

    pub fn is_empty(&self) -> bool {
        !self.resync && self.topics.is_empty()
    }

    pub fn needs_agents(&self) -> bool {
        self.topics.contains(&Topic::AgentStatus) || self.topics.contains(&Topic::PaneLifecycle)
    }

    pub fn needs_worktrees(&self) -> bool {
        self.topics.contains(&Topic::PaneLifecycle)
    }

    pub fn needs_git_pr(&self) -> bool {
        self.topics.contains(&Topic::GitPr)
    }

    pub fn needs_foreman(&self) -> bool {
        self.topics.contains(&Topic::Foreman)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SubscriberState {
    last_seq: HashMap<Topic, u64>,
    backoff: Duration,
    logged_disconnect: bool,
    connected: bool,
}

impl Default for SubscriberState {
    fn default() -> Self {
        Self {
            last_seq: HashMap::new(),
            backoff: INITIAL_RECONNECT_BACKOFF,
            logged_disconnect: false,
            connected: false,
        }
    }
}

impl SubscriberState {
    pub fn on_connected(&mut self) {
        self.connected = true;
        self.backoff = INITIAL_RECONNECT_BACKOFF;
        self.logged_disconnect = false;
    }

    pub fn on_event(&mut self, event: &EventEnvelope) {
        let entry = self.last_seq.entry(event.topic).or_insert(0);
        if event.seq > *entry {
            *entry = event.seq;
        }
    }

    pub fn on_resync_required(&mut self, topic: Topic, earliest_seq: u64) {
        let target = earliest_seq.saturating_sub(1);
        let entry = self.last_seq.entry(topic).or_insert(0);
        if target > *entry {
            *entry = target;
        }
    }

    pub fn on_disconnect(&mut self) -> (Duration, bool) {
        self.connected = false;
        let sleep_for = self.backoff;
        self.backoff = next_backoff(self.backoff);
        let should_log = !self.logged_disconnect;
        self.logged_disconnect = true;
        (sleep_for, should_log)
    }

    pub fn since(&self) -> &HashMap<Topic, u64> {
        &self.last_seq
    }

    #[cfg(test)]
    pub fn is_connected(&self) -> bool {
        self.connected
    }
}

pub(crate) struct SubscriberHandle {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for SubscriberHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

pub(crate) fn spawn_subscriber(
    instance_id: String,
    event_tx: mpsc::Sender<AppEvent>,
) -> SubscriberHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let thread = thread::spawn(move || run_subscriber(instance_id, event_tx, thread_stop));
    SubscriberHandle {
        stop,
        thread: Some(thread),
    }
}

fn run_subscriber(instance_id: String, event_tx: mpsc::Sender<AppEvent>, stop: Arc<AtomicBool>) {
    let mut state = SubscriberState::default();
    while !stop.load(Ordering::Relaxed) {
        match subscribe(&instance_id, SUBSCRIBED_TOPICS, state.since()) {
            Ok(mut sub) => {
                state.on_connected();
                if event_tx.send(AppEvent::BrokerConnected).is_err() {
                    return;
                }
                if !pump_subscription(&mut sub, &mut state, &event_tx, &stop) {
                    return;
                }
                let (sleep_for, should_log) = state.on_disconnect();
                if should_log {
                    warn!("event broker disconnected; falling back to polling");
                }
                if event_tx.send(AppEvent::BrokerDisconnected).is_err() {
                    return;
                }
                if !sleep_interruptibly(sleep_for, &stop) {
                    return;
                }
            }
            Err(error) => {
                let (sleep_for, should_log) = state.on_disconnect();
                if should_log {
                    warn!(%error, "event broker unreachable; falling back to polling");
                    if event_tx.send(AppEvent::BrokerDisconnected).is_err() {
                        return;
                    }
                }
                if !sleep_interruptibly(sleep_for, &stop) {
                    return;
                }
            }
        }
    }
}

fn pump_subscription(
    sub: &mut Subscription,
    state: &mut SubscriberState,
    event_tx: &mpsc::Sender<AppEvent>,
    stop: &AtomicBool,
) -> bool {
    while !stop.load(Ordering::Relaxed) {
        match sub.recv_timeout(RECV_POLL_TIMEOUT) {
            SubscriptionItem::Event(event) => {
                state.on_event(&event);
                if event_tx.send(AppEvent::BrokerEvent(event)).is_err() {
                    return false;
                }
            }
            SubscriptionItem::ResyncRequired {
                topic,
                earliest_seq,
            } => {
                state.on_resync_required(topic, earliest_seq);
                if event_tx.send(AppEvent::BrokerResyncRequired).is_err() {
                    return false;
                }
            }
            SubscriptionItem::Timeout => {}
            SubscriptionItem::Disconnected => return true,
        }
    }
    false
}

fn sleep_interruptibly(duration: Duration, stop: &AtomicBool) -> bool {
    let mut remaining = duration;
    while !remaining.is_zero() {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let slice = remaining.min(SLEEP_SLICE);
        thread::sleep(slice);
        remaining = remaining.saturating_sub(slice);
    }
    !stop.load(Ordering::Relaxed)
}
