//! What a running node tells the person who started it: plain lines about its connections, a
//! download and what is wrong. [`Reporter`] decides; it knows neither sockets nor the clock.

use crate::p2p::{Health, Net, Problem};
use std::io::IsTerminal;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long nobody may be connected before the reason is given.
const ALONE: Duration = Duration::from_secs(30);
/// A node that was up to date does not mention shorter interruptions.
const INTERRUPTION: Duration = Duration::from_secs(10);
/// A look at the chains of the others that takes no longer is not mentioned.
const SHORT_LOOK: Duration = Duration::from_secs(2);
/// While nothing changes, a line this often shows that the node is alive.
const SIGN_OF_LIFE: Duration = Duration::from_secs(600);
const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");

#[derive(Clone, Copy, PartialEq)]
enum State {
    Alone,
    Checking,
    Downloading,
    /// Another node has a better chain that this one could not get.
    Behind,
    UpToDate,
}

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Connection(State),
    Problem(Problem),
}

pub struct Reporter {
    /// Pause between two lines about a download.
    interval: Duration,
    /// The port that nodes of this network use.
    port: u16,
    /// The address under which others can connect to this node.
    public: Option<String>,
    state: State,
    since: Instant,
    /// The last line and its time.
    shown: Option<(Shown, Instant)>,
}

impl Reporter {
    pub fn new(start: Instant, terminal: bool, port: u16, public: Option<String>) -> Reporter {
        Reporter {
            interval: Duration::from_secs(if terminal { 10 } else { 60 }),
            port,
            public,
            state: State::Alone,
            since: start,
            shown: None,
        }
    }

    /// The line for this moment, if there is something new to say. Called about once a second.
    pub fn line(&mut self, health: &Health, now: Instant) -> Option<String> {
        let state = match health {
            Health { peers: 0, .. } => State::Alone,
            Health {
                target: Some(_), ..
            } => State::Downloading,
            Health { checking: true, .. } => State::Checking,
            Health { missed: true, .. } => State::Behind,
            _ => State::UpToDate,
        };
        if state != self.state {
            (self.state, self.since) = (state, now);
        }
        let lasted = now.duration_since(self.since);
        let last = self.shown.map(|(shown, _)| shown);
        let up_to_date = Shown::Connection(State::UpToDate);
        if state != State::UpToDate && last == Some(up_to_date) && lasted < INTERRUPTION {
            return None;
        }
        let new = match state {
            State::Alone if lasted >= ALONE => Shown::Problem(health.problem),
            // At the start, or with a reason given already, there is no connection to lose.
            State::Alone if !matches!(last, Some(Shown::Connection(_))) => return None,
            State::Checking if lasted < SHORT_LOOK => return None,
            _ => Shown::Connection(state),
        };
        if let Some((shown, at)) = self.shown {
            let pause = match new {
                Shown::Connection(State::Downloading) => self.interval,
                _ => SIGN_OF_LIFE,
            };
            if shown == new && now.duration_since(at) < pause {
                return None;
            }
        }
        self.shown = Some((new, now));
        Some(match new {
            Shown::Problem(problem) => self.advice(problem),
            Shown::Connection(State::Alone) => {
                "Connection lost. Looking for other nodes...".to_owned()
            }
            Shown::Connection(state) => format!("{} {}", connected(health), news(state, health)),
        })
    }

    fn advice(&self, problem: Problem) -> String {
        if let (Some(address), Problem::NoAddress | Problem::Unreachable) = (&self.public, problem)
        {
            return format!("No other node found yet. Waiting for others to connect to {address}.");
        }
        match problem {
            Problem::NoAddress => "No other node is known, and this version has no built-in \
                                   addresses. Start it with --seeds HOST:PORT."
                .to_owned(),
            Problem::Unresolved => "The names of other nodes cannot be looked up. Is this \
                                    computer connected to the internet? Still trying..."
                .to_owned(),
            Problem::Unreachable => format!(
                "No other node answers. Check the internet connection. A firewall may block \
                 outgoing connections to port {}. Still trying...",
                self.port
            ),
            Problem::HungUp => "The nodes that answer hang up again. Perhaps they have no free \
                                place. Still trying..."
                .to_owned(),
            Problem::OtherNetwork => format!(
                "The nodes that answer run another network or version. Get the newest version: \
                 {RELEASES}"
            ),
        }
    }
}

fn connected(health: &Health) -> String {
    let nodes = if health.peers == 1 { "node" } else { "nodes" };
    format!("Connected to {} {nodes}.", health.peers)
}

fn news(state: State, health: &Health) -> String {
    let height = grouped(health.height);
    match (state, health.target) {
        (State::Downloading, Some(target)) => {
            // Blocks can arrive before the download is closed.
            let percent = (health.height.saturating_mul(100) / target.max(1)).min(99);
            let target = grouped(target);
            format!("Downloading: block {height} of {target} ({percent}%)")
        }
        (State::Checking, _) if health.peers == 1 => "Comparing its chain...".to_owned(),
        (State::Checking, _) => "Comparing their chains...".to_owned(),
        (State::Behind, _) => format!(
            "Stopped at block {height}: another node has a longer chain, but it could not be \
             taken over"
        ),
        _ => format!("Up to date at block {height}"),
    }
}

/// 80012 as 80,012.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// Prints the lines for `net` on a thread of its own.
pub fn start(net: Arc<Net>, port: u16, public: Option<String>) {
    let terminal = std::io::stdout().is_terminal();
    std::thread::spawn(move || {
        let mut reporter = Reporter::new(Instant::now(), terminal, port, public);
        loop {
            if let Some(line) = reporter.line(&net.health(), Instant::now()) {
                println!("{line}");
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reporter with the time in seconds since its start.
    struct Watch(Reporter, Instant);

    impl Watch {
        fn new(terminal: bool, public: Option<&str>) -> Watch {
            let start = Instant::now();
            let public = public.map(str::to_owned);
            Watch(Reporter::new(start, terminal, 19090, public), start)
        }

        /// The lines of the seconds from `from` to `to`, each with its second.
        fn during(&mut self, from: u64, to: u64, health: Health) -> Vec<(u64, String)> {
            (from..=to)
                .filter_map(|second| {
                    let line = self.0.line(&health, self.1 + Duration::from_secs(second))?;
                    Some((second, line))
                })
                .collect()
        }
    }

    fn health(peers: usize, height: u64) -> Health {
        Health {
            peers,
            height,
            target: None,
            checking: false,
            missed: false,
            problem: Problem::Unreachable,
        }
    }

    fn at(seconds: &[u64], line: &str) -> Vec<(u64, String)> {
        seconds.iter().map(|s| (*s, line.to_owned())).collect()
    }

    #[test]
    fn a_download_is_shown_with_its_progress_and_its_end() {
        for (terminal, times) in [(true, &[1, 11, 21][..]), (false, &[1])] {
            let mut watch = Watch::new(terminal, None);
            let download = Health {
                target: Some(80_000),
                ..health(3, 12_400)
            };
            assert_eq!(
                watch.during(1, 30, download),
                at(
                    times,
                    "Connected to 3 nodes. Downloading: block 12,400 of 80,000 (15%)"
                )
            );
            assert_eq!(
                watch.during(31, 700, health(1, 80_012)),
                at(
                    &[31, 631],
                    "Connected to 1 node. Up to date at block 80,012"
                )
            );
        }
    }

    #[test]
    fn progress_appears_once_a_minute_in_a_log() {
        let mut watch = Watch::new(false, None);
        let download = Health {
            target: Some(7),
            ..health(1, 7)
        };
        assert_eq!(
            watch.during(1, 130, download),
            at(
                &[1, 61, 121],
                "Connected to 1 node. Downloading: block 7 of 7 (99%)"
            ),
            "the end is reached when the download is over"
        );
    }

    #[test]
    fn nothing_is_up_to_date_before_the_other_chains_were_examined() {
        let mut watch = Watch::new(true, None);
        let checking = Health {
            checking: true,
            ..health(2, 0)
        };
        // a short look needs no line
        assert_eq!(watch.during(1, 2, checking.clone()), []);
        assert_eq!(
            watch.during(3, 60, checking),
            at(&[3], "Connected to 2 nodes. Comparing their chains...")
        );
        assert_eq!(
            watch.during(61, 61, health(2, 0)),
            at(&[61], "Connected to 2 nodes. Up to date at block 0")
        );
    }

    #[test]
    fn a_longer_chain_that_cannot_be_had_is_not_called_up_to_date() {
        let mut watch = Watch::new(true, None);
        let missed = Health {
            missed: true,
            ..health(2, 50)
        };
        assert_eq!(
            watch.during(1, 100, missed),
            at(
                &[1],
                "Connected to 2 nodes. Stopped at block 50: another node has a longer chain, but \
                 it could not be taken over"
            )
        );
    }

    #[test]
    fn a_node_that_finds_nobody_says_why_after_half_a_minute() {
        for (problem, expected) in [
            (
                Problem::NoAddress,
                "No other node is known, and this version has no built-in addresses. Start it \
                 with --seeds HOST:PORT.",
            ),
            (
                Problem::Unresolved,
                "The names of other nodes cannot be looked up. Is this computer connected to the \
                 internet? Still trying...",
            ),
            (
                Problem::Unreachable,
                "No other node answers. Check the internet connection. A firewall may block \
                 outgoing connections to port 19090. Still trying...",
            ),
            (
                Problem::HungUp,
                "The nodes that answer hang up again. Perhaps they have no free place. Still \
                 trying...",
            ),
            (
                Problem::OtherNetwork,
                "The nodes that answer run another network or version. Get the newest version: \
                 https://github.com/onurislam/weyaChain/releases",
            ),
        ] {
            let mut watch = Watch::new(true, None);
            let alone = Health {
                problem,
                ..health(0, 5)
            };
            assert_eq!(watch.during(0, 700, alone), at(&[30, 630], expected));
        }
    }

    #[test]
    fn another_problem_is_named_at_once() {
        let mut watch = Watch::new(true, None);
        watch.during(0, 40, health(0, 0));
        let other = Health {
            problem: Problem::OtherNetwork,
            ..health(0, 0)
        };
        assert_eq!(watch.during(41, 60, other).len(), 1);
    }

    #[test]
    fn the_first_public_node_waits_for_others() {
        for problem in [Problem::NoAddress, Problem::Unreachable] {
            let mut watch = Watch::new(false, Some("a.example:19090"));
            let alone = Health {
                problem,
                ..health(0, 0)
            };
            assert_eq!(
                watch.during(0, 60, alone),
                at(
                    &[30],
                    "No other node found yet. Waiting for others to connect to a.example:19090."
                )
            );
        }
    }

    #[test]
    fn a_lost_connection_is_reported_and_then_its_reason() {
        let mut watch = Watch::new(true, None);
        watch.during(0, 1, health(1, 9));
        let lines = watch.during(2, 60, health(0, 9));
        assert_eq!(
            lines[0],
            (12, "Connection lost. Looking for other nodes...".to_owned())
        );
        assert_eq!((lines.len(), lines[1].0), (2, 32));
        assert!(lines[1].1.starts_with("No other node answers."));
        assert_eq!(
            watch.during(61, 61, health(1, 9)),
            at(&[61], "Connected to 1 node. Up to date at block 9")
        );
    }

    #[test]
    fn a_short_interruption_leaves_no_trace() {
        let mut watch = Watch::new(true, None);
        watch.during(0, 1, health(2, 9));
        let checking = Health {
            checking: true,
            ..health(2, 9)
        };
        let catching_up = Health {
            target: Some(10),
            ..health(2, 9)
        };
        assert_eq!(watch.during(2, 5, checking), []);
        assert_eq!(watch.during(6, 9, catching_up.clone()), []);
        assert_eq!(watch.during(10, 15, health(2, 10)), []);
        assert_eq!(watch.during(16, 20, health(0, 10)), []);
        assert_eq!(watch.during(21, 40, health(1, 10)), []);
        // a long one is no interruption
        assert_eq!(watch.during(41, 51, catching_up).len(), 1);
    }
}
