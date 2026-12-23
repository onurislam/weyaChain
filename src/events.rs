//! Live chain events as Server-Sent Events. The node publishes them where its chain changes; the
//! gateway follows one node stream and passes the events on to its clients.

use crate::http::write_all_within;
use serde::{Deserialize, Serialize};
use std::io;
use std::net::TcpStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use weyachain::Chain;

/// Events a subscriber may fall behind before it is disconnected.
const QUEUE: usize = 64;
/// Streams of a node; its only regular subscribers are gateways.
const NODE_STREAMS: usize = 8;
/// A silent stream gets a comment line this often, so both ends notice a dead connection.
pub const HEARTBEAT: Duration = Duration::from_secs(15);
const WRITE_DEADLINE: Duration = Duration::from_secs(10);

/// Each event names the current tip. Several blocks may arrive as one event, for example
/// during a sync, so clients fetch what lies between.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Block {
        height: u64,
        hash: String,
    },
    /// Blocks above `fork_height` were replaced; `depth` of them are gone.
    Reorg {
        fork_height: u64,
        depth: u64,
        height: u64,
        hash: String,
    },
}

impl Event {
    /// The current tip of `chain` as a block event.
    pub fn tip(chain: &Chain) -> Option<Event> {
        let entry = chain.tip_entry().ok()?;
        Some(Event::Block {
            height: entry.header.index,
            hash: hex::encode(entry.hash),
        })
    }

    pub fn to_sse(&self) -> String {
        let name = match self {
            Event::Block { .. } => "block",
            Event::Reorg { .. } => "reorg",
        };
        let data = serde_json::to_string(self).unwrap_or_default();
        format!("event: {name}\ndata: {data}\n\n")
    }
}

/// Reads an event back from one line of a stream; other lines give `None`.
pub fn parse_line(line: &str) -> Option<Event> {
    serde_json::from_str(line.strip_prefix("data: ")?).ok()
}

/// What happened when `new` replaced `old`.
pub fn between(old: &Chain, new: &Chain) -> Option<Event> {
    let (from, to) = (old.tip_entry().ok()?, new.tip_entry().ok()?);
    if from.hash == to.hash {
        return None;
    }
    let depth = old.reorg_depth_to(new);
    if depth == 0 {
        return Event::tip(new);
    }
    Some(Event::Reorg {
        fork_height: from.header.index.saturating_sub(depth),
        depth,
        height: to.header.index,
        hash: hex::encode(to.hash),
    })
}

struct Subscribers {
    next_id: u64,
    senders: Vec<(u64, SyncSender<Event>)>,
    /// Open subscriptions, including those that were cut off and have not noticed yet.
    open: usize,
    latest: Option<Event>,
    reorgs: u64,
    last_reorg_depth: u64,
}

/// Hands events to a limited number of subscribers without ever waiting for one.
#[derive(Clone)]
pub struct Hub {
    subscribers: Arc<Mutex<Subscribers>>,
    max: usize,
}

impl Default for Hub {
    fn default() -> Self {
        Hub::new(NODE_STREAMS)
    }
}

impl Hub {
    pub fn new(max: usize) -> Hub {
        Hub {
            subscribers: Arc::new(Mutex::new(Subscribers {
                next_id: 0,
                senders: Vec::new(),
                open: 0,
                latest: None,
                reorgs: 0,
                last_reorg_depth: 0,
            })),
            max,
        }
    }

    pub fn publish(&self, event: Event) {
        let mut inner = self.subscribers.lock().unwrap();
        inner
            .senders
            .retain(|(_, sender)| sender.try_send(event.clone()).is_ok());
        if let Event::Reorg { depth, .. } = &event {
            inner.reorgs += 1;
            inner.last_reorg_depth = *depth;
        }
        // Kept as a plain block: a later subscriber only needs to know where the tip is.
        let (Event::Block { height, hash } | Event::Reorg { height, hash, .. }) = event;
        inner.latest = Some(Event::Block { height, hash });
    }

    /// Number of reorgs published so far, and the depth of the last one.
    pub fn reorgs(&self) -> (u64, u64) {
        let inner = self.subscribers.lock().unwrap();
        (inner.reorgs, inner.last_reorg_depth)
    }

    /// A subscription and the last event before it; `None` if all places are taken.
    pub fn subscribe(&self) -> Option<(Subscription, Option<Event>)> {
        let mut inner = self.subscribers.lock().unwrap();
        if inner.open >= self.max {
            return None;
        }
        let (sender, events) = sync_channel(QUEUE);
        let id = inner.next_id;
        inner.next_id += 1;
        inner.open += 1;
        inner.senders.push((id, sender));
        let subscription = Subscription {
            hub: self.clone(),
            id,
            events,
        };
        Some((subscription, inner.latest.clone()))
    }
}

pub struct Subscription {
    hub: Hub,
    id: u64,
    events: Receiver<Event>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Wait {
    Event(Event),
    Idle,
    /// The subscriber fell too far behind.
    Dropped,
}

impl Subscription {
    pub fn wait(&self, timeout: Duration) -> Wait {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Wait::Event(event),
            Err(RecvTimeoutError::Timeout) => Wait::Idle,
            Err(RecvTimeoutError::Disconnected) => Wait::Dropped,
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut inner = self.hub.subscribers.lock().unwrap();
        inner.open -= 1;
        inner.senders.retain(|(id, _)| *id != self.id);
    }
}

/// Serves one client until it leaves or falls behind. `extra` is asked for more output at the
/// start, after every event and on every heartbeat.
pub fn stream_events(
    stream: &mut TcpStream,
    subscription: &Subscription,
    first: Option<Event>,
    headers: &str,
    mut extra: impl FnMut() -> Option<String>,
) -> io::Result<()> {
    let mut send = |text: &str| write_all_within(stream, text.as_bytes(), WRITE_DEADLINE);
    send(&format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nX-Accel-Buffering: no\r\nConnection: close\r\n{headers}\r\nretry: 3000\n\n"
    ))?;
    if let Some(event) = first {
        send(&event.to_sse())?;
    }
    loop {
        if let Some(text) = extra() {
            send(&text)?;
        }
        match subscription.wait(HEARTBEAT) {
            Wait::Event(event) => send(&event.to_sse())?,
            Wait::Idle => send(": ping\n\n")?,
            Wait::Dropped => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    fn block(height: u64) -> Event {
        Event::Block {
            height,
            hash: format!("{height:064x}"),
        }
    }

    #[test]
    fn full_subscriber_is_dropped_and_others_continue() {
        let hub = Hub::new(4);
        let (stuck, _) = hub.subscribe().unwrap();
        let (reader, _) = hub.subscribe().unwrap();
        let count = QUEUE as u64 + 5;
        for height in 0..count {
            hub.publish(block(height));
            assert_eq!(reader.wait(Duration::ZERO), Wait::Event(block(height)));
        }
        for height in 0..QUEUE as u64 {
            assert_eq!(stuck.wait(Duration::ZERO), Wait::Event(block(height)));
        }
        assert_eq!(stuck.wait(Duration::ZERO), Wait::Dropped);
    }

    #[test]
    fn subscriptions_are_limited_and_released() {
        let hub = Hub::new(1);
        let first = hub.subscribe();
        assert!(first.is_some());
        assert!(hub.subscribe().is_none());
        drop(first);
        assert!(hub.subscribe().is_some());
    }

    #[test]
    fn a_new_subscriber_learns_the_latest_event() {
        let hub = Hub::new(2);
        assert_eq!(hub.subscribe().unwrap().1, None);
        hub.publish(block(7));
        assert_eq!(hub.subscribe().unwrap().1, Some(block(7)));
    }

    #[test]
    fn events_survive_the_wire_format() {
        let reorg = Event::Reorg {
            fork_height: 3,
            depth: 2,
            height: 6,
            hash: "ab".repeat(32),
        };
        for event in [block(5), reorg] {
            let text = event.to_sse();
            assert!(text.ends_with("\n\n"));
            let found: Vec<Event> = text.lines().filter_map(parse_line).collect();
            assert_eq!(found, [event]);
        }
    }

    #[test]
    fn a_stream_sends_the_first_event_then_new_ones_and_extras() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hub = Hub::new(1);
        let (subscription, _) = hub.subscribe().unwrap();
        hub.publish(block(2));
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut calls = 0;
            let _ = stream_events(
                &mut stream,
                &subscription,
                Some(block(1)),
                "X-A: b\r\n",
                || {
                    calls += 1;
                    Some(format!("event: extra\ndata: {calls}\n\n"))
                },
            );
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let mut text = String::new();
        let mut chunk = [0u8; 512];
        while !text.contains("data: 2\n") {
            let count = client.read(&mut chunk).unwrap();
            assert!(count > 0, "{text}");
            text.push_str(std::str::from_utf8(&chunk[..count]).unwrap());
        }
        assert!(text.contains("Content-Type: text/event-stream\r\n"));
        assert!(text.contains("X-A: b\r\n"));
        let order = ["\"height\":1", "data: 1\n", "\"height\":2", "data: 2\n"];
        let at: Vec<_> = order.map(|part| text.find(part).unwrap()).into();
        assert!(at.is_sorted(), "{text}");
        drop(client);
        hub.publish(block(3));
        hub.publish(block(4));
        drop(hub);
        let _ = server;
    }

    #[test]
    fn an_old_reorg_is_not_replayed_to_a_new_subscriber() {
        let hub = Hub::new(1);
        hub.publish(Event::Reorg {
            fork_height: 3,
            depth: 2,
            height: 6,
            hash: format!("{:064x}", 6),
        });
        assert_eq!(hub.subscribe().unwrap().1, Some(block(6)));
    }
}
