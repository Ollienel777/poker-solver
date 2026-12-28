//! `solver compare-preflop`: how far apart two preflop strategies of one game are.
//!
//! It prints the reach-weighted mean L1 distance of `pk_preflop::distance`, the number the
//! convergence of a multiway solve is judged by (DECISIONS P110): two runs with different seeds
//! at the same iterations give the seed-to-seed distance, and two strategy files of one run the
//! change between them. Then it lists the decisions that add the most to it.
//!
//! Two files that both record their game (DECISIONS P110) are refused if their config hashes
//! differ: the config was changed under its name. Under one config hash, a game hash,
//! abstraction or bucket counts that differ are shown and warned of, and the files compared; a
//! file that records no game is compared by its config name and preflop tree alone, with a
//! warning.

use std::path::PathBuf;

use anyhow::Result;
use clap::Args as ClapArgs;
use pk_preflop::{StrategyFile, distance};

use crate::format::{field, thousands};

/// The options of `solver compare-preflop`.
#[derive(Debug, ClapArgs)]
pub struct Args {
    /// A strategy file
    #[arg(value_name = "A")]
    pub a: PathBuf,

    /// Another strategy file of the same config
    #[arg(value_name = "B")]
    pub b: PathBuf,

    /// The decisions to list, those that add the most to the distance first
    #[arg(long, value_name = "N", default_value_t = 10)]
    pub top: usize,
}

pub fn run(args: &Args) -> Result<()> {
    let a = StrategyFile::load(&args.a)?;
    let b = StrategyFile::load(&args.b)?;
    let d = distance(&a, &b)?;
    for (label, file, path) in [("A", &a, &args.a), ("B", &b, &args.b)] {
        field(
            label,
            format!(
                "{}, {} iterations, seed {}, from {}",
                file.config,
                thousands(file.iterations),
                file.seed,
                path.display()
            ),
        );
    }
    field("Game", game_line(&a, &b));
    field(
        "Distance",
        format!(
            "{:.4}, the mean L1 distance over {} decisions, weighted by how often play reaches \
             each; 0 is the same strategy, 2 none in common",
            d.mean,
            thousands(d.nodes.len() as u64)
        ),
    );
    let total: f64 = d.nodes.iter().map(|n| n.1).sum();
    let mut nodes: Vec<&(String, f64, f64)> = d.nodes.iter().filter(|n| n.1 > 0.0).collect();
    nodes.sort_by(|x, y| (y.1 * y.2).total_cmp(&(x.1 * x.2)));
    if !nodes.is_empty() && args.top > 0 {
        println!();
        println!(
            "{:>10}  {:>8}  {:>8}  decision",
            "reach", "distance", "share"
        );
        for (path, reach, node) in nodes.into_iter().take(args.top) {
            let place = if path.is_empty() { "the root" } else { path };
            let part = if total > 0.0 && d.mean > 0.0 {
                reach * node / total / d.mean
            } else {
                0.0
            };
            println!(
                "{:>10.4}  {:>8.4}  {:>7.1}%  {place}",
                reach,
                node,
                100.0 * part
            );
        }
    }
    Ok(())
}

/// What the two files' recorded games say of the comparison. Config hashes that differ never
/// get here: `distance` refuses them.
fn game_line(a: &StrategyFile, b: &StrategyFile) -> String {
    match (&a.game, &b.game) {
        (Some(x), Some(y)) if x == y => format!("the same: {x}"),
        (Some(x), Some(y)) => format!(
            "warning: one config, but the solves' games differ, so the distance is between \
             different abstractions: A has {x}; B has {y}"
        ),
        (x, y) => {
            let which = match (x, y) {
                (None, None) => "neither file records a game hash",
                (None, _) => "A records no game hash",
                _ => "B records no game hash",
            };
            format!(
                "warning: {which}, so the files are matched by their config name and preflop \
                 tree alone"
            )
        }
    }
}
