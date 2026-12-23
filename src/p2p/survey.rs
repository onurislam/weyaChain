//! Checks the headers of a chain that a peer offers, without keeping them.
//!
//! A survey shows how much work the chain holds before anything is installed. Its memory does
//! not grow with the chain, apart from one hash per [`MARK_INTERVAL`] headers.

use super::{Fault, fault};
use weyachain::Chain;
use weyachain::block::{BlockHeader, Hash, Target};
use weyachain::chain::{ChainParams, Checkpoint, MAX_FUTURE_BLOCK_SECONDS};

/// The survey remembers the hash of every header at this distance, to recognise the chain again.
pub const MARK_INTERVAL: usize = 2_000;
/// Hashes of a chain with up to this many new headers are kept, so they are not fetched twice.
pub const WINDOW: usize = 10_000;

pub struct Survey {
    /// The newest block that the chain shares with ours.
    pub fork: u64,
    pub fork_hash: Hash,
    /// Work of the whole chain, from genesis to `last`.
    pub work: u128,
    pub last: BlockHeader,
    pub tip: Hash,
    /// Headers above `fork`.
    pub count: usize,
    /// Hashes of the headers `MARK_INTERVAL`, 2 * `MARK_INTERVAL`... above `fork`.
    pub marks: Vec<Hash>,
    /// The hashes of all headers above `fork`, if there are at most [`WINDOW`].
    pub hashes: Option<Vec<Hash>>,
    params: ChainParams,
    genesis: Target,
    checkpoints: Vec<Checkpoint>,
    /// Height and timestamp of the header that starts the current retarget window.
    anchor: Option<(u64, u64)>,
    /// The work of one header with this target. It rarely changes, and computing it is slow.
    unit: (Target, u128),
}

impl Survey {
    /// Starts at the last of `headers` that our chain has, or their parent. Returns the survey and
    /// how many of `headers` it has skipped.
    pub fn start(chain: &Chain, headers: &[BlockHeader]) -> Result<(Survey, usize), Fault> {
        let not_connected = || fault(20, "headers do not connect to our chain");
        let first = headers.first().ok_or_else(not_connected)?;
        let mut fork = chain
            .height_of(&first.prev_hash)
            .ok_or_else(not_connected)?;
        // The locator is sparse, so the answer may begin with blocks that both chains have.
        let mut skipped = 0;
        for header in headers {
            let ours = chain.headers.get(fork + 1);
            if ours.is_none_or(|entry| entry.hash != header.hash()) {
                break;
            }
            fork += 1;
            skipped += 1;
        }
        let entry = chain.headers.get(fork).ok_or_else(not_connected)?;
        let genesis = chain.headers.get(0).ok_or_else(not_connected)?;
        // Either the next anchor is still to come, or it is the newest one up to the fork.
        let interval = chain.params.retarget_interval;
        let anchor = fork
            .checked_div(interval)
            .map(|windows| (windows * interval).max(1))
            .and_then(|height| Some((height, chain.header(height)?.timestamp)))
            .filter(|(height, _)| *height <= fork);
        let survey = Survey {
            fork,
            fork_hash: entry.hash,
            work: entry.work,
            last: entry.header.clone(),
            tip: entry.hash,
            count: 0,
            marks: Vec::new(),
            hashes: Some(Vec::new()),
            params: chain.params,
            genesis: genesis.header.target,
            checkpoints: chain.checkpoints.clone(),
            anchor,
            unit: (entry.header.target, entry.header.target.work()),
        };
        Ok((survey, skipped))
    }

    /// Appends headers. `now` is the Unix time in seconds.
    pub fn extend(&mut self, headers: &[BlockHeader], now: u64) -> Result<(), Fault> {
        headers.iter().try_for_each(|header| self.push(header, now))
    }

    fn push(&mut self, header: &BlockHeader, now: u64) -> Result<(), Fault> {
        let last = &self.last;
        let hash = header.hash();
        if Some(header.index) != last.index.checked_add(1)
            || header.prev_hash != self.tip
            || header.timestamp <= last.timestamp
            || !header.target.is_met_by(&hash)
        {
            return Err(fault(
                100,
                "invalid header (link, timestamp or proof of work)",
            ));
        }
        if header.timestamp > now.saturating_add(MAX_FUTURE_BLOCK_SECONDS) {
            // Clocks differ, so this alone does not ban.
            return Err(fault(20, "header from the future"));
        }
        let anchor = self.params.retarget_anchor(header.index);
        let started = self
            .anchor
            .filter(|(height, _)| Some(*height) == anchor)
            .map(|(_, timestamp)| timestamp);
        let target = self.params.target_after(last, started, self.genesis);
        if target.ok() != Some(header.target) {
            return Err(fault(100, "header with the wrong difficulty"));
        }
        let pinned = self.checkpoints.iter().find(|cp| cp.height == header.index);
        if pinned.is_some_and(|checkpoint| checkpoint.hash != hash) {
            return Err(fault(50, "peer chain contradicts a checkpoint"));
        }
        if self.unit.0 != header.target {
            self.unit = (header.target, header.target.work());
        }
        let interval = self.params.retarget_interval;
        if interval > 0 && (header.index == 1 || header.index.is_multiple_of(interval)) {
            self.anchor = Some((header.index, header.timestamp));
        }
        self.work = self.work.saturating_add(self.unit.1);
        self.count += 1;
        if self.count.is_multiple_of(MARK_INTERVAL) {
            self.marks.push(hash);
        }
        if let Some(hashes) = &mut self.hashes {
            if hashes.len() < WINDOW {
                hashes.push(hash);
            } else {
                self.hashes = None;
            }
        }
        self.last = header.clone();
        self.tip = hash;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weyachain::chain::{CoinMetadata, genesis_block};

    const NOW: u64 = 100_000_000;

    fn chain(retarget_interval: u64) -> Chain {
        let params = ChainParams {
            block_reward: 50,
            min_fee: 0,
            coinbase_maturity: 1,
            target_block_time: 30,
            retarget_interval,
            max_block_transactions: 10,
            max_block_bytes: 1024 * 1024,
            max_reorg_depth: 0,
        };
        let coin = CoinMetadata {
            name: "Survey Coin".into(),
            symbol: "SC".into(),
            decimals: 2,
        };
        // Four leading zero bits leave room to become harder and easier again.
        let genesis = genesis_block(4, Vec::new(), &coin, params).unwrap();
        let version = weyachain::PROTOCOL_VERSION;
        Chain::new_with_coin("survey".into(), version, genesis, coin, params).unwrap()
    }

    /// The next header by the rules of the chain. Headers alone, so no state is needed.
    fn next(chain: &Chain, gap: u64, salt: u8) -> BlockHeader {
        let tip = chain.tip_entry().unwrap();
        let mut header = BlockHeader {
            index: tip.header.index + 1,
            prev_hash: tip.hash,
            merkle_root: [salt; 32],
            state_root: [0; 32],
            timestamp: tip.header.timestamp + gap,
            target: chain.next_target().unwrap(),
            nonce: 0,
        };
        solve(&mut header);
        header
    }

    fn solve(header: &mut BlockHeader) {
        while !header.meets_difficulty() {
            header.nonce += 1;
        }
    }

    fn grow(chain: &mut Chain, count: usize, gap: impl Fn(u64) -> u64, salt: u8) {
        for _ in 0..count {
            let gap = gap(chain.height().unwrap());
            let header = next(chain, gap, salt);
            chain.headers.push(header);
        }
    }

    fn survey(ours: &Chain, theirs: &Chain) -> Survey {
        let from = ours
            .find_in_locator(&theirs.locator())
            .max(theirs.find_in_locator(&ours.locator()))
            .unwrap();
        let headers = theirs.headers_after(from.min(theirs.height().unwrap() - 1), usize::MAX);
        let (mut survey, skipped) = Survey::start(ours, &headers).map_err(|f| f.reason).unwrap();
        for part in headers[skipped..].chunks(500) {
            survey.extend(part, NOW).map_err(|f| f.reason).unwrap();
        }
        survey
    }

    #[test]
    fn a_survey_follows_the_difficulty_rule_of_the_chain() {
        for interval in [0, 2, 3, 10] {
            let mut theirs = chain(interval);
            // fast and slow stretches, so that the target moves both ways
            grow(
                &mut theirs,
                400,
                |h| if h / 12 % 2 == 0 { 20 } else { 70 },
                1,
            );
            for fork in [0, 1, 2, 9, 10, 11, 57] {
                let mut ours = theirs.clone();
                ours.headers.truncate(fork + 1);
                let result = survey(&ours, &theirs);
                assert_eq!(result.fork, fork);
                assert_eq!(result.work, theirs.cumulative_work());
                assert_eq!(result.tip, theirs.tip_entry().unwrap().hash);
                assert_eq!(result.count as u64, 400 - fork);
            }
        }
    }

    /// The limit that stopped every new node after 35 days of blocks was 100,000.
    #[test]
    fn a_chain_of_any_length_fits_into_little_memory() {
        let ours = chain(10);
        let mut theirs = ours.clone();
        grow(&mut theirs, 100_500, |_| 30, 1);
        let result = survey(&ours, &theirs);
        assert_eq!(result.count, 100_500);
        assert_eq!(result.work, theirs.cumulative_work());
        assert_eq!(result.marks.len(), 50);
        assert_eq!(result.marks[0], theirs.headers.get(2_000).unwrap().hash);
        assert!(result.hashes.is_none());
    }

    #[test]
    fn short_chains_keep_their_hashes_and_the_true_fork_is_found() {
        let mut ours = chain(10);
        grow(&mut ours, 90, |_| 30, 1);
        let mut theirs = ours.clone();
        theirs.headers.truncate(41);
        grow(&mut theirs, 70, |_| 30, 2);
        let headers = theirs.headers_after(20, usize::MAX);
        let (mut result, skipped) = Survey::start(&ours, &headers)
            .map_err(|f| f.reason)
            .unwrap();
        assert_eq!((result.fork, skipped), (40, 20));
        assert!(result.extend(&headers[skipped..], NOW).is_ok());
        let hashes = result.hashes.unwrap();
        assert_eq!(hashes.len(), 70);
        assert_eq!(hashes[0], theirs.headers.get(41).unwrap().hash);
    }

    #[test]
    fn headers_that_break_a_rule_are_refused() {
        let mut ours = chain(10);
        grow(&mut ours, 25, |_| 30, 1);
        let good = next(&ours, 30, 1);
        let refused = |change: &dyn Fn(&mut BlockHeader), now: u64| {
            let mut header = good.clone();
            change(&mut header);
            solve(&mut header);
            let (mut survey, _) = Survey::start(&ours, std::slice::from_ref(&good))
                .map_err(|f| f.reason)
                .unwrap();
            survey.extend(&[header], now).err().map(|f| f.penalty)
        };
        assert_eq!(refused(&|_| {}, NOW), None);
        assert_eq!(refused(&|h| h.index += 1, NOW), Some(100));
        assert_eq!(refused(&|h| h.prev_hash = [1; 32], NOW), Some(100));
        assert_eq!(refused(&|h| h.timestamp -= 30, NOW), Some(100));
        assert_eq!(refused(&|h| h.target = Target::MAX, NOW), Some(100));
        let now = good.timestamp - MAX_FUTURE_BLOCK_SECONDS;
        assert_eq!(refused(&|_| {}, now), None);
        assert_eq!(refused(&|_| {}, now - 1), Some(20));
        let mut unsolved = good.clone();
        while unsolved.meets_difficulty() {
            unsolved.nonce += 1;
        }
        let start = |chain: &Chain| Survey::start(chain, std::slice::from_ref(&good));
        let (mut survey, _) = start(&ours).map_err(|f| f.reason).unwrap();
        assert!(survey.extend(&[unsolved], NOW).is_err());
        let mut pinned = ours.clone();
        pinned.checkpoints = vec![Checkpoint {
            height: 26,
            hash: [9; 32],
        }];
        let (mut survey, _) = start(&pinned).map_err(|f| f.reason).unwrap();
        assert_eq!(
            survey
                .extend(std::slice::from_ref(&good), NOW)
                .err()
                .unwrap()
                .penalty,
            50
        );
        assert!(start(&chain(10)).is_err(), "not connected");
    }
}
