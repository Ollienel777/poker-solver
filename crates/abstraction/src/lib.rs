//! Equity histograms, k-means and bucket tables for the preflop solver.
//!
//! Built in milestone M6. Hands are numbered up to suit relabelling by
//! [`pk_core::HandIndexer::hold_em`], the hole cards and the board as two rounds.
//!
//! - [`river`] is each river hand's exact equity against a random opponent, the table the other
//!   streets are built from.
//! - [`histograms`] describes each flop and turn hand by the histogram of its river equity over
//!   the runouts.
//! - [`kmeans`] clusters the histograms, or the river's equities, under earth mover's distance.
//! - [`buckets`] runs the whole pipeline for a street and keeps its buckets in a file.

pub mod buckets;
pub mod histograms;
pub mod kmeans;
pub mod river;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub use buckets::{BucketError, BucketFile, BucketParams, BucketTable, Header, Street, build};
pub use histograms::{Count, DEFAULT_BINS, Histograms};
pub use kmeans::{Clustering, KMeans, cluster};
pub use river::{EQUITY_SCALE, OPPONENT_HANDS, RiverEquity, board_equities};

/// What a build reports as it runs, through the callback it is given.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Progress {
    /// Boards of five cards whose hands are in the river equity table, of the total.
    RiverEquity { boards: u64, total: u64 },
    /// Hands of the street with `board_cards` on the board whose histograms are built, of the
    /// total.
    Histograms {
        board_cards: u8,
        hands: u64,
        total: u64,
    },
    /// Centres chosen by k-means++, of the clusters asked for.
    Seeding { centres: usize, total: usize },
    /// An iteration of k-means done: the points whose cluster it changed, and the weighted mean
    /// distance from a point to its centre, in the points' units, as it assigned them.
    Iteration {
        iteration: usize,
        moved: u64,
        cost: f64,
    },
}

/// Counts work done on many threads, and passes the count to a report each time it passes
/// another hundredth of the total, and at the end, never a smaller count after a larger one.
struct Reporter<F> {
    total: u64,
    every: u64,
    done: AtomicU64,
    reported: Mutex<u64>,
    report: F,
}

impl<F: Fn(u64) + Sync> Reporter<F> {
    fn new(total: u64, report: F) -> Reporter<F> {
        Reporter {
            total,
            every: (total / 100).max(1),
            done: AtomicU64::new(0),
            reported: Mutex::new(0),
            report,
        }
    }

    fn add(&self, work: u64) {
        let before = self.done.fetch_add(work, Ordering::Relaxed);
        let after = before + work;
        if after / self.every > before / self.every || after == self.total {
            let mut reported = self.reported.lock().expect("no report panics");
            if after > *reported {
                *reported = after;
                (self.report)(after);
            }
        }
    }
}
