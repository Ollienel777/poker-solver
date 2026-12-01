//! The river equity table: each river hand's equity against a random opponent.
//!
//! On a river board every hand's strength is fixed, so a hand's equity against an opponent who
//! holds any two of the other cards, each pair as likely as the next, is a count: of the 990 hands
//! that share no card with it, how many it beats and how many it ties. The table stores
//! `2 × wins + ties` as a `u16` out of [`EQUITY_SCALE`], 1,980. Equity is exact, and the table is
//! the same on every build, on any number of threads.
//!
//! # The sweep
//!
//! [`board_equities`] counts for all 1,081 hands of a board at once, with the method of the
//! postflop solver's showdown evaluation in whole numbers (DECISIONS P10, P91). Sort the hands from
//! weakest to strongest and walk the blocks of equal strength, keeping `S`, the number of hands
//! added so far, and `S_c`, the number of those that hold card `c`. For a hand `h` holding `a` and
//! `b`, in a block:
//!
//! 1. Before its block is added, `W(h) = S − S_a − S_b`: every added hand is weaker, and `h`
//!    itself is not added yet.
//! 2. After, `W(h) + T(h) = S − S_a − S_b + 1`, by inclusion and exclusion: the one added hand
//!    that holds both cards, `h` itself, was taken away twice.
//!
//! So `2W + T = W + (W + T)`.
//!
//! # The table
//!
//! [`RiverEquity::build`] runs the sweep once for each of the 134,459 boards of five cards up to
//! suit relabelling, in parallel, and writes each hand's count at its index under
//! [`HandIndexer::hold_em`]`(5)`. Relabelling the suits keeps a hand's board in its class, so no two
//! boards write the same index, and two hands of one board that share an index are isomorphic and
//! write the same count.
//!
//! # References
//!
//! - Johanson, Waugh, Bowling and Zinkevich, *Accelerating Best Response Calculation in Large
//!   Extensive Games*, IJCAI (2011): evaluating a showdown for every hand at once by sorting the
//!   hands by strength, with card removal corrected by inclusion and exclusion over the cards each
//!   hand holds.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};

use pk_core::{CardSet, Combo, HandIndexer, HandRank, NUM_CARDS, evaluate};
use rayon::prelude::*;

use crate::Progress;

/// The hands an opponent can hold on a river, given a hand: two of the 45 cards left.
pub const OPPONENT_HANDS: u16 = 990;

/// The count that stands for an equity of 1: `2 × wins + ties` against every opponent hand.
pub const EQUITY_SCALE: u16 = 2 * OPPONENT_HANDS;

/// How many boards of the table's build go by between two reports of progress.
const REPORT_EVERY: u64 = 1_000;

/// Each hand of a five-card board, in combo order, with its `2 × wins + ties` against the 990
/// hands it can meet there.
///
/// # Panics
///
/// If the board does not hold five cards.
pub fn board_equities(board: CardSet) -> Vec<(Combo, u16)> {
    assert_eq!(board.len(), 5, "a river board holds five cards");
    let mut hands: Vec<(HandRank, Combo)> = Combo::all()
        .filter(|combo| !combo.intersects(board))
        .map(|combo| (evaluate(board | combo.cards()), combo))
        .collect();
    hands.sort_unstable();

    let mut added = 0u32;
    let mut holding = [0u32; NUM_CARDS];
    let without = |holding: &[u32; NUM_CARDS], added: u32, combo: Combo| {
        added - holding[combo.lo().index()] - holding[combo.hi().index()]
    };
    let mut counts = vec![0u32; hands.len()];
    let mut start = 0;
    while start < hands.len() {
        let strength = hands[start].0;
        let end = start
            + hands[start..]
                .iter()
                .take_while(|&&(rank, _)| rank == strength)
                .count();
        for (count, &(_, combo)) in counts[start..end].iter_mut().zip(&hands[start..end]) {
            *count = without(&holding, added, combo);
        }
        for &(_, combo) in &hands[start..end] {
            added += 1;
            holding[combo.lo().index()] += 1;
            holding[combo.hi().index()] += 1;
        }
        for (count, &(_, combo)) in counts[start..end].iter_mut().zip(&hands[start..end]) {
            *count += without(&holding, added, combo) + 1;
        }
        start = end;
    }

    let mut equities: Vec<(Combo, u16)> = hands
        .iter()
        .zip(&counts)
        .map(|(&(_, combo), &count)| (combo, count as u16))
        .collect();
    equities.sort_unstable();
    equities
}

/// Every river hand's `2 × wins + ties` against a random opponent, by its index under
/// [`HandIndexer::hold_em`]`(5)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiverEquity {
    counts: Vec<u16>,
}

impl RiverEquity {
    /// Builds the table, sweeping every board of five cards up to suit relabelling on the
    /// current rayon pool. `progress` hears of the boards done, in increasing order, every 1,000
    /// boards and at the end.
    pub fn build(progress: &(dyn Fn(Progress) + Sync)) -> RiverEquity {
        let hands = HandIndexer::hold_em(5);
        let boards = HandIndexer::new(&[5]);
        let total = boards.size(0);
        let table: Vec<AtomicU16> = (0..hands.size(1))
            .map(|_| AtomicU16::new(u16::MAX))
            .collect();
        let done = AtomicU64::new(0);
        let reported = Mutex::new(0);
        (0..total).into_par_iter().for_each(|board| {
            let board = boards.unindex(0, board)[0];
            for (combo, count) in board_equities(board) {
                let index = hands.index(&[combo.cards(), board]);
                table[index as usize].store(count, Ordering::Relaxed);
            }
            let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
            if finished.is_multiple_of(REPORT_EVERY) || finished == total {
                let mut reported = reported.lock().expect("no report panics");
                if finished > *reported {
                    *reported = finished;
                    progress(Progress::RiverEquity {
                        boards: finished,
                        total,
                    });
                }
            }
        });

        let counts: Vec<u16> = table.into_iter().map(AtomicU16::into_inner).collect();
        assert!(
            counts.iter().all(|&count| count <= EQUITY_SCALE),
            "every river index is written"
        );
        RiverEquity { counts }
    }

    /// The table from counts already built, by river index.
    ///
    /// # Panics
    ///
    /// If there is not one count for each river index, or a count is over [`EQUITY_SCALE`].
    pub fn from_counts(counts: Vec<u16>) -> RiverEquity {
        assert_eq!(
            counts.len() as u64,
            HandIndexer::hold_em(5).size(1),
            "one count for each river index"
        );
        assert!(counts.iter().all(|&count| count <= EQUITY_SCALE));
        RiverEquity { counts }
    }

    /// The `2 × wins + ties` of the river hands of index `index`, out of [`EQUITY_SCALE`].
    pub fn count(&self, index: u64) -> u16 {
        self.counts[index as usize]
    }

    /// The equity of the river hands of index `index`, from 0 to 1.
    pub fn equity(&self, index: u64) -> f64 {
        f64::from(self.count(index)) / f64::from(EQUITY_SCALE)
    }

    /// Every count, by river index.
    pub fn counts(&self) -> &[u16] {
        &self.counts
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use pk_core::{Card, NUM_COMBOS, Range, range_vs_range};
    use rand_chacha::ChaCha8Rng;
    use rand_chacha::rand_core::{Rng, SeedableRng};

    use super::*;

    fn cards(s: &str) -> CardSet {
        s.parse().unwrap()
    }

    fn combo(s: &str) -> Combo {
        s.parse().unwrap()
    }

    fn count_of(equities: &[(Combo, u16)], hand: &str) -> u16 {
        let hand = combo(hand);
        equities.iter().find(|&&(c, _)| c == hand).unwrap().1
    }

    /// `2 × wins + ties` by comparing the hand with every opponent hand directly.
    fn brute_force(board: CardSet, hand: Combo) -> u16 {
        let strength = evaluate(board | hand.cards());
        Combo::all()
            .filter(|other| !other.intersects(board | hand.cards()))
            .map(
                |other| match strength.cmp(&evaluate(board | other.cards())) {
                    std::cmp::Ordering::Greater => 2,
                    std::cmp::Ordering::Equal => 1,
                    std::cmp::Ordering::Less => 0,
                },
            )
            .sum()
    }

    /// Five distinct cards and two more off them, from a seeded generator.
    fn random_hand(rng: &mut ChaCha8Rng) -> (Combo, CardSet) {
        let mut chosen = CardSet::EMPTY;
        let mut deal = || loop {
            let card = Card::from_index(rng.next_u32() as usize % NUM_CARDS);
            if chosen.insert(card) {
                return card;
            }
        };
        let hand = Combo::new(deal(), deal());
        let board: CardSet = (0..5).map(|_| deal()).collect();
        (hand, board)
    }

    #[test]
    fn the_sweep_counts_as_comparing_every_pair_does() {
        for board in [
            "Ks7d2c9h3s",
            "AsKsQsJsTs",
            "2c2d2h7s7c",
            "9c8c7c6c5d",
            "AhAdKhKdQc",
        ] {
            let board = cards(board);
            let equities = board_equities(board);
            assert_eq!(equities.len(), 1_081);
            for &(hand, count) in &equities {
                assert_eq!(count, brute_force(board, hand), "{hand} on {board}");
            }
        }
    }

    #[test]
    fn a_board_shares_its_equity_evenly() {
        // Each pair of hands that can meet splits two points between them.
        for board in ["Ks7d2c9h3s", "Th9h8h2c2d"] {
            let total: u64 = board_equities(cards(board))
                .iter()
                .map(|&(_, count)| u64::from(count))
                .sum();
            assert_eq!(total, 1_081 * u64::from(OPPONENT_HANDS));
        }
    }

    #[test]
    fn the_counts_read_as_the_hands_do() {
        // A royal flush on the board: every hand plays the board and ties.
        let royal = board_equities(cards("AsKsQsJsTs"));
        assert!(royal.iter().all(|&(_, count)| count == OPPONENT_HANDS));

        let equities = board_equities(cards("Ks7d2c9h3s"));
        // Top set wins against everything but nothing: no hand beats it here.
        assert_eq!(count_of(&equities, "KhKd"), EQUITY_SCALE);
        // The weakest hand, with no pair and the lowest kickers, loses to almost everything.
        let worst = equities.iter().map(|&(_, count)| count).min().unwrap();
        assert_eq!(count_of(&equities, "5c4d"), worst);
        assert!(worst < 100);
    }

    #[test]
    fn the_counts_match_the_equity_calculator_on_random_hands() {
        let mut rng = ChaCha8Rng::seed_from_u64(52);
        for _ in 0..200 {
            let (hand, board) = random_hand(&mut rng);
            let count = count_of(&board_equities(board), &hand.to_string());
            let mut hero = Range::empty();
            hero.set(hand, 1.0);
            let share = range_vs_range(&hero, &Range::full(), board)
                .unwrap()
                .share();
            let expected = share * f64::from(EQUITY_SCALE);
            assert!(
                (f64::from(count) - expected).abs() < 1e-9,
                "{hand} on {board}: {count} against {expected}"
            );
        }
    }

    #[test]
    fn a_table_rejects_counts_of_the_wrong_length() {
        let result = std::panic::catch_unwind(|| RiverEquity::from_counts(vec![0; NUM_COMBOS]));
        assert!(result.is_err());
    }

    /// The whole table: its build time, every index written, and random hands as dealt read back
    /// from it as their board's sweep and the equity calculator give them.
    #[test]
    #[ignore = "slow"]
    fn the_whole_table_matches_the_sweep_and_the_calculator_on_random_hands() {
        let start = Instant::now();
        let table = RiverEquity::build(&|_| {});
        println!("built the river equity table in {:.1?}", start.elapsed());
        assert_eq!(table.counts().len(), 123_156_254);

        let indexer = HandIndexer::hold_em(5);
        let mut rng = ChaCha8Rng::seed_from_u64(91);
        for _ in 0..10_000 {
            let (hand, board) = random_hand(&mut rng);
            let index = indexer.index(&[hand.cards(), board]);
            let count = table.count(index);
            assert_eq!(count, count_of(&board_equities(board), &hand.to_string()));
            assert_eq!(count, brute_force(board, hand));
        }
        assert_eq!(table, RiverEquity::from_counts(table.counts().to_vec()));
    }
}
