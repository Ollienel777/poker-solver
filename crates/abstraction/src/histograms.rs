//! Equity histograms for the flop and the turn.
//!
//! A flop or turn hand is described by how its river equity spreads over the ways its board can
//! finish: on the turn over the 46 river cards, on the flop over the 1,081 pairs of a turn and a
//! river card. Each runout's equity is the river table's exact count (DECISIONS P91), and falls in
//! one of `bins` bins of equal width over equity from 0 to 1: a count `c` out of 1,980 in bin
//! `⌊c × bins / 1980⌋`, with equity 1 in the last bin.
//!
//! [`Histograms`] keeps them cumulatively, as the clustering reads them: entry `b` of a hand's row
//! is the number of runouts in bins 0 to `b`, so the last entry is the number of runouts, the
//! histogram's whole mass. The earth mover's distance between two histograms on the same bins is
//! the L1 distance between their rows, over the number of runouts (DECISIONS P11). Each hand also
//! has its class size, the number of hands as dealt that its index stands for, by which the
//! clustering weighs it (DECISIONS P93).
//!
//! # References
//!
//! - Johanson, Burch, Valenzano and Bowling, *Evaluating State-Space Abstractions in
//!   Extensive-Form Games*, AAMAS (2013): describing a hand by the distribution of its final
//!   equity over the runouts, clustered by k-means with earth mover's distance.

use pk_core::{CardSet, HandIndexer, class_size};
use rayon::prelude::*;

use crate::river::{EQUITY_SCALE, RiverEquity};
use crate::{Progress, Reporter};

/// The bins of a histogram unless a build asks for others.
pub const DEFAULT_BINS: usize = 50;

/// The hands whose rows one task of a build fills.
const CHUNK: usize = 4_096;

/// A whole number type that holds the cumulative counts of a street's rows.
pub trait Count: Copy + Default + Send + Sync + Into<u32> + TryFrom<u32> + 'static {}

impl Count for u8 {}
impl Count for u16 {}

/// The cumulative equity histogram and class size of every hand of a street, by its index under
/// [`HandIndexer::hold_em`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histograms<T> {
    board_cards: u8,
    bins: usize,
    runouts: u32,
    /// One row of `bins` cumulative counts for each hand, in index order.
    rows: Vec<T>,
    class_sizes: Vec<u8>,
}

impl Histograms<u16> {
    /// The flop's 1,286,792 hands, each over its 1,081 runouts of a turn and a river card.
    pub fn flop(
        river: &RiverEquity,
        bins: usize,
        progress: &(dyn Fn(Progress) + Sync),
    ) -> Histograms<u16> {
        Histograms::build(river, 3, bins, progress)
    }
}

impl Histograms<u8> {
    /// The turn's 13,960,050 hands, each over its 46 river cards.
    pub fn turn(
        river: &RiverEquity,
        bins: usize,
        progress: &(dyn Fn(Progress) + Sync),
    ) -> Histograms<u8> {
        Histograms::build(river, 4, bins, progress)
    }
}

impl<T: Count> Histograms<T> {
    /// Fills every hand's row in parallel on the current rayon pool. Each hand's row depends on
    /// that hand alone, so the result is the same on any number of threads. `progress` hears of
    /// the hands done, in increasing order.
    fn build(
        river: &RiverEquity,
        board_cards: u8,
        bins: usize,
        progress: &(dyn Fn(Progress) + Sync),
    ) -> Histograms<T> {
        assert!(bins >= 2, "a histogram has at least two bins");
        let hands = HandIndexer::hold_em(board_cards);
        let rivers = HandIndexer::hold_em(5);
        let size = hands.size(1) as usize;
        let runouts = runouts(board_cards);
        assert!(
            T::try_from(runouts).is_ok(),
            "the count type holds {runouts} runouts"
        );

        let mut rows = vec![T::default(); size * bins];
        let mut class_sizes = vec![0u8; size];
        let reporter = Reporter::new(size as u64, |done| {
            progress(Progress::Histograms {
                board_cards,
                hands: done,
                total: size as u64,
            })
        });
        rows.par_chunks_mut(bins * CHUNK)
            .zip(class_sizes.par_chunks_mut(CHUNK))
            .enumerate()
            .for_each(|(chunk, (rows, sizes))| {
                let mut histogram = vec![0u32; bins];
                for (offset, (row, size)) in rows.chunks_mut(bins).zip(sizes.iter_mut()).enumerate()
                {
                    let index = (chunk * CHUNK + offset) as u64;
                    let [hole, board, ..] = hands.unindex(1, index);
                    *size = class_size(&[hole, board]) as u8;
                    hand_histogram(hole, board, &mut histogram, |full| {
                        river.count(rivers.index(&[hole, full]))
                    });
                    let mut total = 0;
                    for (entry, &count) in row.iter_mut().zip(&histogram) {
                        total += count;
                        *entry = T::try_from(total).ok().expect("a count fits its type");
                    }
                }
                reporter.add(sizes.len() as u64);
            });

        Histograms {
            board_cards,
            bins,
            runouts,
            rows,
            class_sizes,
        }
    }

    /// The number of cards on the street's board: 3 on the flop, 4 on the turn.
    pub fn board_cards(&self) -> u8 {
        self.board_cards
    }

    pub fn bins(&self) -> usize {
        self.bins
    }

    /// The number of runouts each histogram counts, its whole mass.
    pub fn runouts(&self) -> u32 {
        self.runouts
    }

    /// The number of hands, one for each index.
    pub fn len(&self) -> usize {
        self.class_sizes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.class_sizes.is_empty()
    }

    /// The cumulative counts of the hands of index `index`.
    pub fn row(&self, index: u64) -> &[T] {
        let start = index as usize * self.bins;
        &self.rows[start..start + self.bins]
    }

    /// The histogram of the hands of index `index`: the runouts in each bin.
    pub fn histogram(&self, index: u64) -> Vec<u32> {
        let mut below = 0;
        self.row(index)
            .iter()
            .map(|&entry| {
                let entry: u32 = entry.into();
                let count = entry - below;
                below = entry;
                count
            })
            .collect()
    }

    /// Every row, one after another in index order.
    pub fn rows(&self) -> &[T] {
        &self.rows
    }

    /// The number of hands as dealt that each index stands for, from 1 to 24.
    pub fn class_sizes(&self) -> &[u8] {
        &self.class_sizes
    }
}

/// The number of ways to finish a board of `board_cards` with two hole cards out: 1,081 pairs of
/// a turn and a river card after a flop, 46 river cards after a turn.
pub fn runouts(board_cards: u8) -> u32 {
    match board_cards {
        3 => 47 * 46 / 2,
        4 => 46,
        _ => panic!("histograms are for the flop and the turn, not a board of {board_cards}"),
    }
}

/// The bin of a river count out of [`EQUITY_SCALE`], among `bins`.
pub fn bin_of(count: u16, bins: usize) -> usize {
    (count as usize * bins / EQUITY_SCALE as usize).min(bins - 1)
}

/// Writes the histogram of the hand `hole` on the flop or turn `board` to `histogram`, one entry a
/// bin: the number of runouts whose river count, as `river_count` gives it for the whole five-card
/// board, falls in each.
pub fn hand_histogram(
    hole: CardSet,
    board: CardSet,
    histogram: &mut [u32],
    mut river_count: impl FnMut(CardSet) -> u16,
) {
    let bins = histogram.len();
    histogram.fill(0);
    let left: Vec<_> = (CardSet::FULL - hole - board).iter().collect();
    match board.len() {
        4 => {
            for &river in &left {
                histogram[bin_of(river_count(board | CardSet::single(river)), bins)] += 1;
            }
        }
        3 => {
            for (i, &turn) in left.iter().enumerate() {
                for &river in &left[i + 1..] {
                    let full = board | CardSet::single(turn) | CardSet::single(river);
                    histogram[bin_of(river_count(full), bins)] += 1;
                }
            }
        }
        cards => panic!("histograms are for the flop and the turn, not a board of {cards}"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use pk_core::Combo;
    use rand_chacha::ChaCha8Rng;
    use rand_chacha::rand_core::{Rng, SeedableRng};

    use super::*;
    use crate::river::board_equities;

    fn cards(s: &str) -> CardSet {
        s.parse().unwrap()
    }

    /// The hand's histogram from sweeping each finished board directly, with no table.
    fn direct(hole: &str, board: &str, bins: usize) -> Vec<u32> {
        let hole = cards(hole);
        let combo = Combo::new(hole.iter().next().unwrap(), hole.iter().nth(1).unwrap());
        let mut histogram = vec![0; bins];
        hand_histogram(hole, cards(board), &mut histogram, |full| {
            let equities = board_equities(full);
            let at = equities.binary_search_by_key(&combo, |&(c, _)| c).unwrap();
            equities[at].1
        });
        histogram
    }

    /// The share of the runouts whose equity is at least `low` and below `high`, by bin.
    fn share_between(histogram: &[u32], low: f64, high: f64) -> f64 {
        let bins = histogram.len() as f64;
        let total: u32 = histogram.iter().sum();
        let within: u32 = histogram
            .iter()
            .enumerate()
            .filter(|&(bin, _)| bin as f64 / bins >= low && (bin as f64 + 1.0) / bins <= high)
            .map(|(_, &count)| count)
            .sum();
        f64::from(within) / f64::from(total)
    }

    #[test]
    fn counts_fall_in_bins_of_equal_width() {
        assert_eq!(bin_of(0, 50), 0);
        assert_eq!(bin_of(39, 50), 0);
        assert_eq!(bin_of(40, 50), 1);
        assert_eq!(bin_of(990, 50), 25);
        assert_eq!(bin_of(1_979, 50), 49);
        assert_eq!(bin_of(EQUITY_SCALE, 50), 49);
        assert_eq!(bin_of(EQUITY_SCALE, 2), 1);
    }

    #[test]
    fn a_histogram_holds_every_runout_once() {
        for (hole, board) in [("AhKh", "Ks7d2c9h"), ("4h3c", "Ks7d2c")] {
            let histogram = direct(hole, board, DEFAULT_BINS);
            let board = cards(board);
            assert_eq!(histogram.iter().sum::<u32>(), runouts(board.len() as u8));
        }
    }

    #[test]
    fn nut_hands_sit_near_equity_one_and_air_near_zero() {
        // Top set on the turn and the flop: almost every runout keeps it ahead of nearly
        // everything.
        let set_turn = direct("KhKd", "Ks7d2c9h", DEFAULT_BINS);
        assert!(share_between(&set_turn, 0.9, 1.0) > 0.95, "{set_turn:?}");
        let set_flop = direct("KhKd", "Ks7d2c", DEFAULT_BINS);
        assert!(share_between(&set_flop, 0.9, 1.0) > 0.9, "{set_flop:?}");

        // No pair and no draw: unpaired runouts leave it below nearly every hand.
        let air_turn = direct("4h3c", "Ks7d2c9h", DEFAULT_BINS);
        assert!(share_between(&air_turn, 0.0, 0.2) > 0.8, "{air_turn:?}");
        let air_flop = direct("4h3c", "KsJd8c", DEFAULT_BINS);
        assert!(share_between(&air_flop, 0.0, 0.3) > 0.75, "{air_flop:?}");
    }

    #[test]
    fn a_flush_draw_is_spread_to_both_ends() {
        // The nut flush draw on a two-tone turn: the nine hearts of 46 rivers make the nuts,
        // the three aces and three tens pair it, and the other 31 leave it ace high.
        let draw = direct("AhTh", "Kh7h2c9s", DEFAULT_BINS);
        assert_eq!(share_between(&draw, 0.95, 1.0), 9.0 / 46.0, "{draw:?}");
        assert_eq!(share_between(&draw, 0.7, 0.95), 6.0 / 46.0, "{draw:?}");
        assert_eq!(share_between(&draw, 0.0, 0.7), 31.0 / 46.0, "{draw:?}");
        // A made hand of about the same average equity sits in the middle instead.
        let pair = direct("9d8d", "Kh7h2c9s", DEFAULT_BINS);
        assert!(share_between(&pair, 0.95, 1.0) < 0.1, "{pair:?}");
    }

    /// Both streets' tables from the whole river table: their build times, every row's mass,
    /// the class sizes summing to the hands as dealt, and random rows equal to the direct sweep.
    #[test]
    #[ignore = "slow"]
    fn the_whole_tables_hold_every_hand_with_its_mass_and_class_size() {
        let river = RiverEquity::build(&|_| {});
        let start = Instant::now();
        let flop = Histograms::flop(&river, DEFAULT_BINS, &|_| {});
        println!("built the flop's histograms in {:.1?}", start.elapsed());
        let start = Instant::now();
        let turn = Histograms::turn(&river, DEFAULT_BINS, &|_| {});
        println!("built the turn's histograms in {:.1?}", start.elapsed());

        check_table(&flop, 1_326 * 19_600);
        check_table(&turn, 1_326 * 230_300);
    }

    fn check_table<T: Count>(table: &Histograms<T>, hands_as_dealt: u64) {
        let indexer = HandIndexer::hold_em(table.board_cards());
        assert_eq!(table.len() as u64, indexer.size(1));
        assert!(
            table
                .rows()
                .chunks(table.bins())
                .all(|row| row[table.bins() - 1].into() == table.runouts())
        );
        let dealt: u64 = table.class_sizes().iter().map(|&s| u64::from(s)).sum();
        assert_eq!(dealt, hands_as_dealt);

        let mut rng = ChaCha8Rng::seed_from_u64(53);
        for _ in 0..20 {
            let index = rng.next_u64() % indexer.size(1);
            let [hole, board, ..] = indexer.unindex(1, index);
            let (hole, board) = (hole.to_string(), board.to_string());
            assert_eq!(table.histogram(index), direct(&hole, &board, table.bins()));
        }
    }
}
