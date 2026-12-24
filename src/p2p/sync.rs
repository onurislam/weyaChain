//! The one sync of the node: it surveys the chains that peers offer, picks the one with the most
//! work, and downloads its blocks from every peer that has them.
//!
//! Everything here happens on one thread. Connections pass answers to it as [`Event`]s, after
//! they have checked that the answer was asked for.

use super::message::*;
use super::survey::{MARK_INTERVAL, Survey, WINDOW};
use super::transport::PeerId;
use super::*;
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};

/// Chains surveyed before one is chosen.
const SURVEYS: usize = 3;
/// Unanswered requests after which a peer is left out of a sync.
const MAX_MISSES: u32 = 2;
/// Batches one peer is asked for at the same time.
const BATCHES_PER_PEER: usize = 2;
/// Blocks that wait for their turn or are on their way.
const MAX_WAITING_BYTES: usize = 64 * 1024 * 1024;
/// A long download is installed and saved every this many blocks, so that it neither piles up
/// in memory nor starts over after a crash.
const STAGE_BLOCKS: usize = 256;
/// Blocks for which a peer is not asked after it did not have one. Doubles each time.
const FIRST_SKIP: u64 = 64;
/// How long a chain that we may not switch to is left alone.
const REFUSAL_PAUSE: Duration = Duration::from_secs(600);
/// A long answer gets this much more time: it is on its way if at least so many bytes arrive per
/// second. The largest message limits the extra time.
const SLOWEST_BYTES_PER_SECOND: f64 = 64.0 * 1024.0;
const IDLE_TICK: Duration = Duration::from_millis(500);
const BUSY_TICK: Duration = Duration::from_millis(5);

#[derive(Clone, Debug)]
pub struct Timing {
    /// How long a peer may take for an answer.
    pub answer: Duration,
    /// How long a complete survey waits for the others.
    pub survey: Duration,
    /// The same if the chain is so short that a better one could still replace it.
    pub brief: Duration,
    /// How long the node looks for more peers before it installs what it could not undo.
    pub settle: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            answer: Duration::from_secs(20),
            survey: Duration::from_secs(60),
            brief: Duration::from_secs(2),
            settle: Duration::from_secs(10),
        }
    }
}

/// `peer` is the number of the connection, `request` that of the request.
pub enum Event {
    Joined {
        peer: Arc<Peer>,
        work: u128,
        tip: Hash,
    },
    Left {
        peer: u64,
    },
    /// The peer has a block that does not fit on our tip.
    Announced {
        peer: u64,
        hash: Hash,
    },
    Headers {
        peer: u64,
        request: u64,
        at: Instant,
        headers: Vec<BlockHeader>,
    },
    Blocks {
        peer: u64,
        request: u64,
        at: Instant,
        blocks: Vec<Block>,
    },
}

/// A connected peer as the sync sees it.
struct Link {
    peer: Arc<Peer>,
    /// Work and tip of its chain, as it says.
    claim: Option<(u128, Hash)>,
    announced: Option<Hash>,
    /// Work and tip of a chain it has that could not be downloaded or was refused.
    missed: Option<(u128, Hash)>,
    survey: Option<Running>,
    /// Its survey took too long before, so nobody waits for it again.
    slow: bool,
    not_before: Option<Instant>,
    next_request: Instant,
    /// When it began to work on its oldest open request, and how much it had sent by then.
    busy_since: Instant,
    bytes_then: u64,
    misses: u32,
    /// It did not have a block, so it is not asked for blocks below this height.
    skip_until: u64,
    skip: u64,
}

struct Running {
    survey: Option<Survey>,
    /// The work it claimed when the survey started, and the tip.
    claim: Option<(u128, Hash)>,
    started: Instant,
    waiting: bool,
    retried: bool,
    finished: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
enum Wanted {
    Survey,
    Stretch,
    Batch(usize),
}

struct Request {
    link: u64,
    wanted: Wanted,
}

/// Up to [`MAX_BLOCKS_PER_MESSAGE`] consecutive blocks.
struct Batch {
    height: u64,
    hashes: Vec<Hash>,
    /// The first blocks of the batch, with the connection each came from.
    blocks: Vec<(Block, u64)>,
    bytes: usize,
    request: Option<u64>,
    failed_by: Vec<u64>,
}

impl Batch {
    fn complete(&self) -> bool {
        self.blocks.len() == self.hashes.len()
    }

    fn last_height(&self) -> u64 {
        self.height + self.hashes.len() as u64 - 1
    }
}

struct Download {
    fork: u64,
    tip: Hash,
    /// Number of blocks above `fork`.
    count: usize,
    marks: Vec<Hash>,
    /// Connections whose survey showed this chain.
    confirmed: HashSet<u64>,
    /// Blocks whose hashes have been handed to `batches`, and the hash of the last one.
    known: usize,
    known_tip: Hash,
    /// Hashes from the last mark on, all from one peer.
    stretch: Vec<Hash>,
    stretch_request: Option<u64>,
    stretch_from: Option<u64>,
    batches: VecDeque<Batch>,
    /// The number of the first batch in `batches`.
    first_batch: usize,
    candidate: Box<Chain>,
    /// Blocks added to `candidate` since it was last installed.
    unsaved: usize,
    installed: bool,
}

impl Download {
    /// Position of the next known hash after `known`, and that hash.
    fn next_mark(&self) -> (usize, Hash) {
        let index = self.known / MARK_INTERVAL;
        match self.marks.get(index) {
            Some(hash) => ((index + 1) * MARK_INTERVAL, *hash),
            None => (self.count, self.tip),
        }
    }

    fn add_hashes(&mut self, hashes: &[Hash]) {
        for part in hashes.chunks(MAX_BLOCKS_PER_MESSAGE) {
            self.batches.push_back(Batch {
                height: self.fork + self.known as u64 + 1,
                hashes: part.to_vec(),
                blocks: Vec::new(),
                bytes: 0,
                request: None,
                failed_by: Vec::new(),
            });
            self.known += part.len();
        }
        if let Some(last) = hashes.last() {
            self.known_tip = *last;
        }
    }

    fn drop_stretch(&mut self) {
        self.stretch.clear();
        self.stretch_request = None;
        self.stretch_from = None;
    }
}

/// How a download ended.
enum End {
    Complete,
    /// Nobody has the next block.
    Exhausted,
    Failed(String),
}

struct Syncer {
    net: Arc<Net>,
    links: HashMap<u64, Link>,
    requests: HashMap<u64, Request>,
    last_request: u64,
    download: Option<Download>,
    left_out: HashSet<PeerId>,
}

pub fn run(net: Arc<Net>, events: Receiver<Event>) {
    let mut syncer = Syncer {
        net,
        links: HashMap::new(),
        requests: HashMap::new(),
        last_request: 0,
        download: None,
        left_out: HashSet::new(),
    };
    let mut more = false;
    while !syncer.net.shutdown.load(Ordering::SeqCst) {
        let event = if more {
            events.try_recv().map_err(|error| match error {
                TryRecvError::Empty => RecvTimeoutError::Timeout,
                TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
            })
        } else {
            events.recv_timeout(if syncer.busy() { BUSY_TICK } else { IDLE_TICK })
        };
        match event {
            Ok(event) => syncer.handle(event),
            // Only now: an answer that waited in the queue was in time.
            Err(RecvTimeoutError::Timeout) => syncer.drop_late_requests(Instant::now()),
            Err(RecvTimeoutError::Disconnected) => return,
        }
        more = syncer.step(Instant::now());
        syncer.publish_looks(Instant::now());
    }
}

impl Syncer {
    /// Tells `Net::health` what is known about the chain of each peer.
    fn publish_looks(&mut self, now: Instant) {
        if self.links.values().any(|link| link.missed.is_some()) {
            let guard = self.net.state.lock().unwrap();
            if let Ok(tip) = guard.chain.tip_entry() {
                for link in self.links.values_mut() {
                    link.missed = link
                        .missed
                        .filter(|(work, hash)| ranks_above((*work, hash), (tip.work, &tip.hash)));
                }
            }
        }
        for link in self.links.values() {
            *link.peer.look.lock().unwrap() = link.look(now);
        }
    }

    fn busy(&self) -> bool {
        self.download.is_some() || self.links.values().any(|link| link.survey.is_some())
    }

    // ---- requests ---------------------------------------------------------------------------

    fn send(&mut self, number: u64, wanted: Wanted, message: &Message) {
        let Some(link) = self.links.get_mut(&number) else {
            return;
        };
        if !self.requests.values().any(|request| request.link == number) {
            link.restart_clock(Instant::now());
        }
        self.last_request += 1;
        let (id, now) = (self.last_request, Instant::now());
        let kind = match wanted {
            Wanted::Batch(_) => Answer::Blocks,
            Wanted::Survey | Wanted::Stretch => Answer::Headers,
        };
        self.requests.insert(
            id,
            Request {
                link: number,
                wanted,
            },
        );
        link.next_request = now + REQUEST_INTERVAL;
        link.peer.expected.lock().unwrap().push_back((kind, id));
        // Fails only if the connection is gone; then `Left` follows.
        link.peer.requests.send(message.encode()).ok();
    }

    fn penalize(&self, number: u64, points: i32, reason: &str) {
        if let Some(link) = self.links.get(&number) {
            self.net.penalize(&link.peer, points, reason);
        }
    }

    fn drop_late_requests(&mut self, now: Instant) {
        let patience = self.net.cfg.timing.answer;
        // A peer answers one request after the other, so only the oldest one can be late.
        let mut oldest: HashMap<u64, u64> = HashMap::new();
        for (id, request) in &self.requests {
            let first = oldest.entry(request.link).or_insert(*id);
            *first = (*first).min(*id);
        }
        for (number, id) in oldest {
            let link = self.links.get(&number);
            if link.is_some_and(|link| !link.is_late(now, patience)) {
                continue;
            }
            let Some(request) = self.requests.remove(&id) else {
                continue;
            };
            self.give_up(&request);
            let Some(link) = self.links.get_mut(&request.link) else {
                continue;
            };
            link.restart_clock(now);
            link.misses += 1;
            if link.misses == MAX_MISSES {
                eprintln!(
                    "p2p: peer {} does not answer, disconnecting",
                    &hex::encode(link.peer.id)[..8]
                );
                if self.download.is_some() {
                    self.left_out.insert(link.peer.id);
                }
                self.net.note_dial_failure(&link.peer.dial_addr);
                link.peer.conn.shutdown();
            }
        }
    }

    /// Makes what the request was for available to others.
    fn give_up(&mut self, request: &Request) {
        match request.wanted {
            Wanted::Survey => {
                if let Some(link) = self.links.get_mut(&request.link) {
                    link.missed = link.claim;
                    link.drop_claims();
                }
            }
            Wanted::Stretch => {
                if let Some(download) = &mut self.download {
                    download.drop_stretch();
                }
            }
            Wanted::Batch(number) => {
                if let Some(batch) = self.batch(number) {
                    batch.request = None;
                    batch.failed_by.push(request.link);
                }
            }
        }
    }

    fn batch(&mut self, number: usize) -> Option<&mut Batch> {
        let download = self.download.as_mut()?;
        let position = number.checked_sub(download.first_batch)?;
        download.batches.get_mut(position)
    }

    // ---- events -----------------------------------------------------------------------------

    fn handle(&mut self, event: Event) {
        match event {
            Event::Joined { peer, work, tip } => {
                let now = Instant::now();
                self.links.insert(
                    peer.number,
                    Link {
                        peer,
                        claim: Some((work, tip)),
                        announced: None,
                        missed: None,
                        survey: None,
                        slow: false,
                        not_before: None,
                        next_request: now,
                        busy_since: now,
                        bytes_then: 0,
                        misses: 0,
                        skip_until: 0,
                        skip: FIRST_SKIP,
                    },
                );
            }
            Event::Left { peer } => {
                let gone: Vec<u64> = self
                    .requests
                    .iter()
                    .filter(|(_, request)| request.link == peer)
                    .map(|(id, _)| *id)
                    .collect();
                for id in gone {
                    if let Some(request) = self.requests.remove(&id) {
                        self.give_up(&request);
                    }
                }
                self.links.remove(&peer);
                if let Some(download) = &mut self.download {
                    download.confirmed.remove(&peer);
                    if download.stretch_from == Some(peer) {
                        download.drop_stretch();
                    }
                }
            }
            Event::Announced { peer, hash } => {
                if let Some(link) = self.links.get_mut(&peer) {
                    link.announced = Some(hash);
                }
            }
            Event::Headers {
                peer,
                request,
                at,
                headers,
            } => match self.answered(peer, request, at) {
                Some(Wanted::Survey) => self.on_survey_headers(peer, headers),
                Some(Wanted::Stretch) => self.on_stretch(peer, headers),
                _ => {}
            },
            Event::Blocks {
                peer,
                request,
                at,
                blocks,
            } => {
                let request = self.request_for(peer, request, &blocks);
                let wanted = request.and_then(|request| self.answered(peer, request, at));
                if let Some(Wanted::Batch(number)) = wanted {
                    self.on_blocks(peer, number, blocks);
                }
            }
        }
    }

    /// The open request that `blocks` answer. That is `expected`, unless an answer was lost: then
    /// the blocks tell. `None` for blocks that nobody waits for any more.
    fn request_for(&self, peer: u64, expected: u64, blocks: &[Block]) -> Option<u64> {
        let (Some(download), Some(first)) = (&self.download, blocks.first()) else {
            return Some(expected);
        };
        let hash = first.header.hash();
        let batches = || download.batches.iter();
        let waits = |batch: &&Batch| batch.hashes.get(batch.blocks.len()) == Some(&hash);
        let open = batches().filter(waits).find_map(|batch| {
            let request = batch.request?;
            (self.requests.get(&request)?.link == peer).then_some(request)
        });
        if open.is_some() {
            return open;
        }
        let late = batches().any(|batch| batch.hashes.contains(&hash))
            || download.candidate.height_of(&hash).is_some();
        (!late).then_some(expected)
    }

    /// What the answer is for; `None` if it came too late.
    fn answered(&mut self, peer: u64, request: u64, at: Instant) -> Option<Wanted> {
        self.links.get_mut(&peer)?.restart_clock(at);
        self.requests.remove(&request).map(|request| request.wanted)
    }

    /// The next thing to do. Returns whether there is more that need not wait for an event.
    fn step(&mut self, now: Instant) -> bool {
        if self.download.is_none() {
            self.start_surveys(now);
            self.continue_surveys(now);
            self.choose(now);
        }
        if self.download.is_none() {
            return false;
        }
        self.request_stretch(now);
        self.request_batches(now);
        match self.validate_next() {
            Ok(more) => more,
            Err(end) => {
                self.finish(end);
                false
            }
        }
    }

    // ---- surveys ----------------------------------------------------------------------------

    fn start_surveys(&mut self, now: Instant) {
        // A survey that takes long keeps running, but does not keep others out.
        let counts = |link: &Link| {
            link.survey.as_ref().is_some_and(|running| {
                running.finished.is_some()
                    || (!link.slow
                        && now.duration_since(running.started) < self.net.cfg.timing.survey)
            })
        };
        let mut taken = self.links.values().filter(|link| counts(link)).count();
        let mut waiting: Vec<(bool, u64)> = self
            .links
            .iter()
            .filter(|(_, link)| link.survey.is_none() && link.has_claims())
            .filter(|(_, link)| link.not_before.is_none_or(|at| at <= now))
            .map(|(number, link)| (link.peer.inbound, *number))
            .collect();
        if waiting.is_empty() || taken >= SURVEYS {
            return;
        }
        // Peers we chose ourselves come first.
        waiting.sort_unstable();
        let guard = self.net.state.lock().unwrap();
        let Ok(tip) = guard.chain.tip_entry() else {
            return;
        };
        for (_, number) in waiting {
            let Some(link) = self.links.get_mut(&number) else {
                continue;
            };
            link.claim = link
                .claim
                .filter(|(work, hash)| ranks_above((*work, hash), (tip.work, &tip.hash)));
            link.announced = link
                .announced
                .filter(|hash| guard.chain.height_of(hash).is_none());
            if !link.has_claims() {
                continue;
            }
            if taken >= SURVEYS {
                break;
            }
            link.survey = Some(Running {
                survey: None,
                claim: link.claim,
                started: now,
                waiting: false,
                retried: false,
                finished: None,
            });
            taken += usize::from(!link.slow);
        }
    }

    fn continue_surveys(&mut self, now: Instant) {
        let due: Vec<u64> = self
            .links
            .iter()
            .filter(|(_, link)| link.due(now))
            .filter(|(_, link)| {
                let running = link.survey.as_ref();
                running.is_some_and(|running| !running.waiting && running.finished.is_none())
            })
            .map(|(number, _)| *number)
            .collect();
        for number in due {
            let Some(running) = self.links.get_mut(&number).and_then(|l| l.survey.as_mut()) else {
                continue;
            };
            running.waiting = true;
            let locator = match &running.survey {
                Some(survey) => vec![survey.tip],
                None => self.net.state.lock().unwrap().chain.locator(),
            };
            let max = MAX_HEADERS_PER_MESSAGE as u32;
            self.send(
                number,
                Wanted::Survey,
                &Message::GetHeaders { locator, max },
            );
        }
    }

    fn on_survey_headers(&mut self, number: u64, headers: Vec<BlockHeader>) {
        let Some(link) = self.links.get_mut(&number) else {
            return;
        };
        let Some(running) = &mut link.survey else {
            return;
        };
        running.waiting = false;
        let mut rest = headers.as_slice();
        let checked = (|| {
            if running.survey.is_none() && !headers.is_empty() {
                let guard = self.net.state.lock().unwrap();
                let (survey, skipped) = Survey::start(&guard.chain, &headers)?;
                running.survey = Some(survey);
                rest = &headers[skipped..];
            }
            match &mut running.survey {
                Some(survey) => survey.extend(rest, unix_now()),
                None => Ok(()),
            }
        })();
        if let Err(fault) = checked {
            link.drop_claims();
            self.penalize(number, fault.penalty, &fault.reason);
            return;
        }
        if headers.len() == MAX_HEADERS_PER_MESSAGE {
            return;
        }
        // The end of its chain. It must hold what the peer claimed.
        let short = running
            .claim
            .is_some_and(|(work, tip)| match &running.survey {
                Some(survey) => survey.work < work,
                None => self
                    .net
                    .state
                    .lock()
                    .unwrap()
                    .chain
                    .height_of(&tip)
                    .is_none(),
            });
        if short && headers.is_empty() && running.survey.is_some() && !running.retried {
            // It may have switched to another chain in the middle.
            running.retried = true;
            running.survey = None;
            return;
        }
        if running
            .survey
            .as_ref()
            .is_some_and(|survey| survey.count > 0)
        {
            running.finished = Some(Instant::now());
        } else {
            link.drop_claims();
        }
        if short {
            self.penalize(number, 20, "its chain has less work than it claimed");
        }
    }

    /// Picks the best of the complete surveys, once it is worth it to stop waiting.
    fn choose(&mut self, now: Instant) {
        let finished = |link: &Link| link.survey.as_ref().and_then(|running| running.finished);
        let Some(first) = self.links.values().filter_map(finished).min() else {
            return;
        };
        let waited = now.duration_since(first);
        let unfinished = |link: &Link| link.survey.is_some() && finished(link).is_none();
        let others = self
            .links
            .values()
            .any(|link| unfinished(link) && !link.slow);
        let guard = self.net.state.lock().unwrap();
        let chain = &guard.chain;
        let (Ok(tip), Ok(height)) = (chain.tip_entry(), chain.height()) else {
            return;
        };
        let max_depth = chain.params.max_reorg_depth;
        let mut best: Option<(u64, u128, Hash)> = None;
        let mut complete = 0;
        for (number, link) in &mut self.links {
            let Some(survey) = link.finished_survey() else {
                continue;
            };
            let shared = chain.headers.get(survey.fork).map(|entry| entry.hash);
            if shared != Some(survey.fork_hash) {
                // Our chain has changed below it. Its claim starts a new survey.
                link.survey = None;
                continue;
            }
            let depth = height.saturating_sub(survey.fork);
            if !ranks_above((survey.work, &survey.tip), (tip.work, &tip.hash)) {
                link.drop_claims();
                continue;
            }
            if max_depth > 0 && depth > max_depth {
                eprintln!(
                    "p2p: WARNING: peer {} has a chain with more work, but switching to it would \
                     discard {depth} blocks (limit {max_depth}). Check that this node is on the \
                     right chain.",
                    &hex::encode(link.peer.id)[..8]
                );
                link.missed = Some((survey.work, survey.tip));
                link.drop_claims();
                link.not_before = Some(now + REFUSAL_PAUSE);
                continue;
            }
            complete += 1;
            let ranks = |other: &(u64, u128, Hash)| {
                ranks_above((survey.work, &survey.tip), (other.1, &other.2))
            };
            if best.as_ref().is_none_or(ranks) {
                best = Some((*number, survey.work, survey.tip));
            }
        }
        let Some((number, _, best_tip)) = best else {
            return;
        };
        let count = self.links[&number].survey_count();
        let final_choice = max_depth > 0 && count as u64 > max_depth;
        let timing = &self.net.cfg.timing;
        let patience = if final_choice {
            timing.survey
        } else {
            timing.brief.min(timing.survey)
        };
        if (others && waited < patience)
            || (final_choice && complete < SURVEYS && waited < timing.settle)
        {
            return;
        }
        drop(guard);
        let mut confirmed = HashSet::new();
        let mut chosen = None;
        for (number, link) in &mut self.links {
            let Some(running) = link.survey.take() else {
                continue;
            };
            if running.finished.is_none() {
                // Its answers are ignored from here on.
                link.slow = true;
                continue;
            }
            if let Some(survey) = running.survey {
                link.claim = Some((survey.work, survey.tip));
                if survey.tip == best_tip {
                    confirmed.insert(*number);
                    chosen = Some(survey);
                }
            }
        }
        self.requests
            .retain(|_, request| request.wanted != Wanted::Survey);
        if let Some(survey) = chosen {
            self.start_download(survey, confirmed);
        }
    }

    // ---- download ---------------------------------------------------------------------------

    fn start_download(&mut self, survey: Survey, confirmed: HashSet<u64>) {
        let base = self.net.state.lock().unwrap().chain.clone();
        let known_tip = survey.fork_hash;
        if base.headers.get(survey.fork).map(|entry| entry.hash) != Some(known_tip) {
            return; // changed a moment ago; the claims start new surveys
        }
        self.left_out.clear();
        for link in self.links.values_mut() {
            link.misses = 0;
        }
        let Ok(candidate) = base.rewound(survey.fork) else {
            eprintln!("p2p: cannot go back to block {} for a sync", survey.fork);
            for number in confirmed {
                if let Some(link) = self.links.get_mut(&number) {
                    link.drop_claims();
                }
            }
            return;
        };
        *self.net.sync_target.lock().unwrap() = Some(survey.last.index);
        let mut download = Download {
            fork: survey.fork,
            tip: survey.tip,
            count: survey.count,
            marks: survey.marks,
            confirmed,
            known: 0,
            known_tip,
            stretch: Vec::new(),
            stretch_request: None,
            stretch_from: None,
            batches: VecDeque::new(),
            first_batch: 0,
            candidate: Box::new(candidate),
            unsaved: 0,
            installed: false,
        };
        if let Some(hashes) = survey.hashes {
            download.add_hashes(&hashes);
        }
        self.download = Some(download);
    }

    /// Asks for the headers up to the next mark, if fewer than a window of blocks are ahead.
    fn request_stretch(&mut self, now: Instant) {
        let Some(download) = &mut self.download else {
            return;
        };
        let ahead: usize = download
            .batches
            .iter()
            .map(|batch| batch.hashes.len())
            .sum();
        if download.known == download.count
            || download.stretch_request.is_some()
            || ahead + MARK_INTERVAL > WINDOW
        {
            return;
        }
        let due = |number: &u64| self.links.get(number).is_some_and(|link| link.due(now));
        let source = match download.stretch_from {
            Some(number) => Some(number).filter(due),
            None => {
                let ready = download.confirmed.iter().copied().filter(due);
                ready.min_by_key(|number| self.links[number].misses)
            }
        };
        let Some(source) = source else {
            return;
        };
        let missing = download.next_mark().0 - download.known - download.stretch.len();
        let from = *download.stretch.last().unwrap_or(&download.known_tip);
        download.stretch_from = Some(source);
        let message = Message::GetHeaders {
            locator: vec![from],
            max: missing.min(MAX_HEADERS_PER_MESSAGE) as u32,
        };
        self.send(source, Wanted::Stretch, &message);
        if let Some(download) = &mut self.download {
            download.stretch_request = Some(self.last_request);
        }
    }

    fn on_stretch(&mut self, number: u64, headers: Vec<BlockHeader>) {
        let Some(download) = &mut self.download else {
            return;
        };
        download.stretch_request = None;
        if headers.is_empty() {
            // It has switched to another chain.
            download.confirmed.remove(&number);
            download.drop_stretch();
            return;
        }
        let (mark, expected) = download.next_mark();
        let mut last = *download.stretch.last().unwrap_or(&download.known_tip);
        for header in &headers {
            if header.prev_hash != last {
                break;
            }
            last = header.hash();
            download.stretch.push(last);
        }
        let length = mark - download.known;
        let linked = download.stretch.last() == Some(&headers[headers.len() - 1].hash());
        let complete = download.stretch.len() == length;
        if !linked || download.stretch.len() > length || (complete && last != expected) {
            // Near the tip an honest peer may have switched to another block since its survey.
            let switched = linked && complete && mark == download.count;
            download.confirmed.remove(&number);
            download.drop_stretch();
            if !switched {
                self.penalize(number, 100, "headers differ from its survey");
            }
        } else if complete {
            let hashes = std::mem::take(&mut download.stretch);
            download.add_hashes(&hashes);
            download.drop_stretch();
        }
    }

    fn request_batches(&mut self, now: Instant) {
        let Some(download) = &self.download else {
            return;
        };
        let mut asked: HashMap<u64, usize> = HashMap::new();
        for request in self.requests.values() {
            if matches!(request.wanted, Wanted::Batch(_)) {
                *asked.entry(request.link).or_default() += 1;
            }
        }
        let on_the_way: usize = asked.values().sum();
        let mut bytes = on_the_way * MAX_BLOCKS_BYTES;
        bytes += download
            .batches
            .iter()
            .map(|batch| batch.bytes)
            .sum::<usize>();
        let mut free: Vec<u64> = self
            .links
            .iter()
            .filter(|(_, link)| link.due(now) && !self.left_out.contains(&link.peer.id))
            .filter(|(number, _)| asked.get(number).is_none_or(|n| *n < BATCHES_PER_PEER))
            .map(|(number, _)| *number)
            .collect();
        let mut chosen = Vec::new();
        for (position, batch) in download.batches.iter().enumerate() {
            // The next batch is always asked for, or a full memory would stop the sync.
            if free.is_empty() || (position > 0 && bytes + MAX_BLOCKS_BYTES > MAX_WAITING_BYTES) {
                break;
            }
            if batch.request.is_some() || batch.complete() {
                continue;
            }
            let able = free
                .iter()
                .copied()
                .filter(|number| self.may_have(*number, download, batch));
            let best = able.min_by_key(|number| {
                (
                    batch.failed_by.contains(number),
                    self.links[number].misses,
                    !download.confirmed.contains(number),
                    asked.get(number).copied().unwrap_or(0),
                )
            });
            let Some(number) = best else { continue };
            // One request at a time: the next one must wait for `REQUEST_INTERVAL`.
            free.retain(|other| *other != number);
            bytes += MAX_BLOCKS_BYTES;
            let hashes = batch.hashes[batch.blocks.len()..].to_vec();
            chosen.push((download.first_batch + position, number, hashes));
        }
        for (batch_number, number, hashes) in chosen {
            let wanted = Wanted::Batch(batch_number);
            self.send(number, wanted, &Message::GetBlocks { hashes });
            let id = self.last_request;
            if let Some(batch) = self.batch(batch_number) {
                batch.request = Some(id);
            }
        }
    }

    /// Whether it makes sense to ask the peer for this batch.
    fn may_have(&self, number: u64, download: &Download, batch: &Batch) -> bool {
        self.links.get(&number).is_some_and(|link| {
            batch.height >= link.skip_until
                && !self.left_out.contains(&link.peer.id)
                && (download.confirmed.contains(&number)
                    || link.peer.info.lock().unwrap().height >= batch.last_height())
        })
    }

    fn on_blocks(&mut self, number: u64, batch_number: usize, blocks: Vec<Block>) {
        let Some(batch) = self.batch(batch_number) else {
            return;
        };
        batch.request = None;
        let missing = &batch.hashes[batch.blocks.len()..];
        let fault = if blocks.len() > missing.len() {
            Some(fault(50, "peer returned more blocks than requested"))
        } else if blocks
            .iter()
            .zip(missing)
            .any(|(block, hash)| block.header.hash() != *hash)
        {
            Some(fault(100, "block does not match the announced header"))
        } else {
            None
        };
        if let Some(fault) = fault {
            batch.failed_by.push(number);
            self.penalize(number, fault.penalty, &fault.reason);
            return;
        }
        let (empty, height) = (blocks.is_empty(), batch.height);
        for block in blocks {
            batch.bytes += block.encoded_len();
            batch.blocks.push((block, number));
        }
        let Some(link) = self.links.get_mut(&number) else {
            return;
        };
        if empty {
            // Pruned, or it is on another chain. No reason to blame it.
            link.skip_until = height + link.skip;
            link.skip = link.skip.saturating_mul(2);
        } else {
            link.skip = FIRST_SKIP;
        }
    }

    /// Adds the next batch to the candidate chain. Returns whether another one is ready.
    fn validate_next(&mut self) -> Result<bool, End> {
        let Some(download) = &mut self.download else {
            return Ok(false);
        };
        let Some(batch) = download.batches.front_mut() else {
            if download.known == download.count {
                return Err(End::Complete);
            }
            let headers_come = download.stretch_request.is_some() || !download.confirmed.is_empty();
            return if headers_come {
                Ok(false)
            } else {
                Err(End::Exhausted)
            };
        };
        if !batch.complete() {
            if batch.request.is_some() {
                return Ok(false);
            }
            let download = self.download.as_ref().expect("checked above");
            let batch = &download.batches[0];
            let someone = self
                .links
                .keys()
                .any(|number| self.may_have(*number, download, batch));
            return if someone {
                Ok(false)
            } else {
                Err(End::Exhausted)
            };
        }
        let blocks = std::mem::take(&mut batch.blocks);
        batch.bytes = 0;
        for (done, (block, from)) in blocks.into_iter().enumerate() {
            if let Err(error) = download.candidate.add_block(block) {
                // The peer is to blame. If the chain itself is invalid, all who serve it go.
                batch.hashes.drain(..done);
                batch.height += done as u64;
                batch.failed_by.push(from);
                let reason = format!("invalid block while syncing: {error}");
                self.penalize(from, 100, &reason);
                return Ok(false);
            }
            download.unsaved += 1;
        }
        download.batches.pop_front();
        download.first_batch += 1;
        let more = download.batches.front().is_some_and(Batch::complete);
        if download.unsaved >= STAGE_BLOCKS
            && (!download.batches.is_empty() || download.known < download.count)
        {
            self.install_stage().map_err(End::Failed)?;
        }
        Ok(more || self.download.as_ref().is_some_and(|d| d.batches.is_empty()))
    }

    /// Installs what has been downloaded so far, unless it is still behind the local chain.
    fn install_stage(&mut self) -> Result<bool, String> {
        let Some(download) = &mut self.download else {
            return Ok(false);
        };
        download.unsaved = 0;
        let candidate = download.candidate.as_ref().clone();
        let installed = install_candidate(&self.net.state, &self.net.chain_path, candidate)?;
        download.installed |= installed;
        let guard = self.net.state.lock().unwrap();
        let tip = |chain: &Chain| chain.headers.last().map(|entry| entry.hash);
        if tip(&guard.chain) == tip(&download.candidate) {
            // The installed chain has let go of the bodies that are on disk now.
            *download.candidate = guard.chain.clone();
        }
        Ok(installed)
    }

    fn finish(&mut self, end: End) {
        let last = match self.download.as_ref().map(|download| download.unsaved) {
            Some(1..) => self.install_stage(),
            _ => Ok(false),
        };
        let Some(download) = self.download.take() else {
            return;
        };
        *self.net.sync_target.lock().unwrap() = None;
        self.requests
            .retain(|_, request| request.wanted == Wanted::Survey);
        self.left_out.clear();
        for link in self.links.values_mut() {
            link.misses = 0;
            link.skip_until = 0;
            link.skip = FIRST_SKIP;
        }
        let failure = match (&end, &last) {
            (_, Err(reason)) | (End::Failed(reason), _) => Some(reason.as_str()),
            (End::Exhausted, _) => Some("no peer has the next blocks (pruned?)"),
            (End::Complete, _) => None,
        };
        let refused = last.is_err() || matches!(end, End::Failed(_));
        if let Some(reason) = failure {
            eprintln!("p2p: sync stopped: {reason}");
        }
        for number in &download.confirmed {
            let Some(link) = self.links.get_mut(number) else {
                continue;
            };
            if failure.is_none() {
                let mut info = link.peer.info.lock().unwrap();
                let height = download.fork + download.count as u64;
                info.height = info.height.max(height);
                info.tip = hex::encode(download.tip);
            } else if refused || !download.installed {
                // Without this, the same attempt would start again at once.
                link.missed = link.claim;
                link.drop_claims();
            }
            if refused {
                link.not_before = Some(Instant::now() + REFUSAL_PAUSE);
            }
        }
        if download.installed || matches!(last, Ok(true)) {
            self.announce_tip(&download.confirmed);
        }
    }

    /// Tells the peers that did not send this chain about the new tip.
    fn announce_tip(&self, confirmed: &HashSet<u64>) {
        let Ok(block) = self.net.state.lock().unwrap().chain.tip() else {
            return;
        };
        let known: Vec<PeerId> = confirmed
            .iter()
            .filter_map(|number| self.links.get(number))
            .map(|link| link.peer.id)
            .collect();
        let net = Arc::clone(&self.net);
        std::thread::spawn(move || net.broadcast(&Message::NewBlock { block }, &known));
    }
}

impl Link {
    fn has_claims(&self) -> bool {
        self.claim.is_some() || self.announced.is_some()
    }

    fn look(&self, now: Instant) -> Look {
        let paused = self.not_before.is_some_and(|at| at > now);
        if self.survey.is_some() || (self.has_claims() && !paused) {
            Look::Open
        } else if self.missed.is_some() {
            Look::Missed
        } else {
            Look::Done
        }
    }

    /// Until the peer announces something new, its chain is of no interest.
    fn drop_claims(&mut self) {
        self.claim = None;
        self.announced = None;
        self.survey = None;
    }

    fn restart_clock(&mut self, at: Instant) {
        self.busy_since = at;
        self.bytes_then = self.peer.conn.received_bytes();
    }

    /// Whether its oldest open request has waited too long.
    fn is_late(&self, now: Instant, patience: Duration) -> bool {
        let arrived = self.peer.conn.received_bytes() - self.bytes_then;
        let arrived = arrived.min(transport::MAX_MESSAGE_BYTES as u64) as f64;
        let extra = Duration::from_secs_f64(arrived / SLOWEST_BYTES_PER_SECOND);
        now.saturating_duration_since(self.busy_since) > patience + extra
    }

    fn finished_survey(&self) -> Option<&Survey> {
        let running = self.survey.as_ref()?;
        running.finished?;
        running.survey.as_ref()
    }

    fn survey_count(&self) -> usize {
        self.finished_survey().map_or(0, |survey| survey.count)
    }

    /// Whether another request fits the peer's message limit, and its answer our own limit.
    fn due(&self, now: Instant) -> bool {
        let received = self.peer.received.lock().unwrap();
        now >= self.next_request
            && (received.bytes <= BYTES_PER_WINDOW / 2
                || now > received.since + BYTES_WINDOW + Duration::from_millis(10))
    }
}

/// The fork choice: more work, then the smaller tip hash.
fn ranks_above(a: (u128, &Hash), b: (u128, &Hash)) -> bool {
    a.0 > b.0 || (a.0 == b.0 && a.1 < b.1)
}
