//! Prometheus metrics of the node and the gateway, in the plain text format.

use crate::NodeState;
use std::collections::BTreeMap;
use std::fmt::{Display, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4";

#[derive(Default)]
struct Text(String);

impl Text {
    fn metric(&mut self, name: &str, kind: &str, help: &str) {
        let _ = writeln!(self.0, "# HELP {name} {help}\n# TYPE {name} {kind}");
    }

    fn single(&mut self, name: &str, kind: &str, help: &str, value: impl Display) {
        self.metric(name, kind, help);
        let _ = writeln!(self.0, "{name} {value}");
    }
}

pub fn node(state: &NodeState, inbound: usize, outbound: usize, target: Option<u64>) -> String {
    let mut text = Text::default();
    if let Ok(tip) = state.chain.tip_entry() {
        text.single(
            "weya_height",
            "gauge",
            "Height of the newest block.",
            tip.header.index,
        );
        text.single(
            "weya_tip_timestamp_seconds",
            "gauge",
            "Timestamp of the newest block.",
            tip.header.timestamp,
        );
    }
    if let Some(target) = target {
        text.single(
            "weya_sync_target_height",
            "gauge",
            "Height that the running sync leads to. Absent when there is none.",
            target,
        );
    }
    text.metric("weya_peers", "gauge", "Connected peers.");
    for (direction, count) in [("inbound", inbound), ("outbound", outbound)] {
        let _ = writeln!(text.0, "weya_peers{{direction=\"{direction}\"}} {count}");
    }
    text.single(
        "weya_pool_transactions",
        "gauge",
        "Pending transactions.",
        state.pool.len(),
    );
    let (reorgs, depth) = state.events.reorgs();
    text.single(
        "weya_reorgs_total",
        "counter",
        "Reorganisations since the node started.",
        reorgs,
    );
    text.single(
        "weya_last_reorg_depth",
        "gauge",
        "Blocks replaced by the last reorganisation.",
        depth,
    );
    text.0
}

/// Counters of the gateway.
#[derive(Default)]
pub struct Gateway {
    requests: Mutex<BTreeMap<(&'static str, u16), u64>>,
    rate_limited: AtomicU64,
}

impl Gateway {
    /// Counts a response. `route` is one of the fixed public routes or `other`, never text
    /// from the client.
    pub fn count(&self, route: &'static str, status: u16) {
        *self
            .requests
            .lock()
            .unwrap()
            .entry((route, status))
            .or_insert(0) += 1;
    }

    pub fn count_rate_limited(&self) {
        self.rate_limited.fetch_add(1, Ordering::Relaxed);
    }

    pub fn render(&self, connections: usize, event_streams: usize) -> String {
        let mut text = Text::default();
        let name = "weya_gateway_requests_total";
        text.metric(name, "counter", "Answered requests.");
        for ((route, status), count) in self.requests.lock().unwrap().iter() {
            let _ = writeln!(
                text.0,
                "{name}{{route=\"{route}\",status=\"{status}\"}} {count}"
            );
        }
        text.single(
            "weya_gateway_rate_limited_total",
            "counter",
            "Requests refused by the rate limit.",
            self.rate_limited.load(Ordering::Relaxed),
        );
        text.single(
            "weya_gateway_connections",
            "gauge",
            "Open connections without event streams.",
            connections,
        );
        text.single(
            "weya_gateway_event_streams",
            "gauge",
            "Open event streams.",
            event_streams,
        );
        text.0
    }
}
