//! The commands, one module each. A command's module holds its arguments, as a struct that
//! derives [`clap::Args`], and its `run`, which prints what the command reports and returns an
//! error for `main` to print.

pub mod build_buckets;
pub mod compare;
pub mod compare_preflop;
pub mod estimate;
pub mod estimate_preflop;
pub mod export_ranges;
pub mod inspect;
pub mod inspect_preflop;
pub mod serve;
pub mod solve_postflop;
pub mod solve_preflop;
