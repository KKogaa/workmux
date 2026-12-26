use std::collections::HashMap;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use super::log::append_unsequenced_best_effort;
use super::types::{
    ClientMsg, EventEnvelope, ServerMsg, SubscriptionItem, Topic, read_frame, socket_path,
    write_frame,
};

const PUBLISH_TIMEOUT: Duration = Duration::from_millis(50);
const PING_TIMEOUT: Duration = Duration::from_millis(200);

pub struct Subscription {
    stream: UnixStream,
}

impl Subscription {
    pub fn recv_timeout(&mut self, timeout: Duration) -> SubscriptionItem {
        let _ = self.stream.set_read_timeout(Some(timeout));
        match read_frame::<_, ServerMsg>(&mut self.stream) {
            Ok(ServerMsg::Event { event }) => SubscriptionItem::Event(event),
            Ok(ServerMsg::ResyncRequired {
                topic,
                earliest_seq,
            }) => SubscriptionItem::ResyncRequired {
                topic,
                earliest_seq,
            },
            Ok(ServerMsg::Pong) => SubscriptionItem::Timeout,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                SubscriptionItem::Timeout
            }
            Err(_) => SubscriptionItem::Disconnected,
        }
    }
}

fn connect(instance_id: &str) -> io::Result<UnixStream> {
    crate::xdg::ensure_runtime_dir().map_err(io::Error::other)?;
    UnixStream::connect(socket_path(instance_id))
}

pub fn publish_best_effort(instance_id: &str, state_base: &Path, event: EventEnvelope) {
    if try_publish_socket(instance_id, &event).is_err() {
        append_unsequenced_best_effort(state_base, &event);
    }
}

fn try_publish_socket(instance_id: &str, event: &EventEnvelope) -> io::Result<()> {
    let mut stream = connect(instance_id)?;
    let _ = stream.set_write_timeout(Some(PUBLISH_TIMEOUT));
    let _ = stream.set_read_timeout(Some(PUBLISH_TIMEOUT));
    write_frame(
        &mut stream,
        &ClientMsg::Publish {
            event: event.clone(),
        },
    )
}

pub fn ping(instance_id: &str) -> bool {
    let Ok(mut stream) = connect(instance_id) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(PING_TIMEOUT));
    let _ = stream.set_read_timeout(Some(PING_TIMEOUT));
    if write_frame(&mut stream, &ClientMsg::Ping).is_err() {
        return false;
    }
    matches!(read_frame::<_, ServerMsg>(&mut stream), Ok(ServerMsg::Pong))
}

pub fn subscribe(
    instance_id: &str,
    topics: &[Topic],
    since: &HashMap<Topic, u64>,
) -> io::Result<Subscription> {
    let mut stream = connect(instance_id)?;
    let _ = stream.set_write_timeout(Some(PUBLISH_TIMEOUT));
    write_frame(
        &mut stream,
        &ClientMsg::Subscribe {
            topics: topics.to_vec(),
            since: since.clone(),
        },
    )?;
    Ok(Subscription { stream })
}
