//! Equity histograms, k-means and bucket tables for the preflop solver.
//!
//! Built in milestone M6. Hands are numbered up to suit relabelling by
//! [`pk_core::HandIndexer::hold_em`], the hole cards and the board as two rounds.
//!
//! - [`river`] is each river hand's exact equity against a random opponent, the table the other
//!   streets are built from.

pub mod river;

pub use river::{EQUITY_SCALE, OPPONENT_HANDS, RiverEquity, board_equities};

/// What a build reports as it runs, through the callback it is given.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Progress {
    /// Boards of five cards whose hands are in the river equity table, of the total.
    RiverEquity { boards: u64, total: u64 },
}
