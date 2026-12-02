//! `solver solve-preflop`: solves a config's abstracted game with Monte Carlo CFR.
//!
//! It prints the config, the bucket files and the game's size, refuses a game whose memory
//! estimate is over the limit, then runs the iterations, printing a row every `--report-every`
//! iterations, and ends with the time, the speed and the peak memory.

use std::time::Instant;

use anyhow::{Result, bail};
use clap::Args as ClapArgs;
use pk_game::Street;
use pk_postflop::peak_resident_bytes;
use pk_preflop::{BucketFiles, CardAbstraction, Game, HandCategories, SolveParams, Solver};

use crate::format::{bytes, duration, field, thousands, threads};
use crate::limits::parse_gigabytes;
use crate::preflop_input::{self, GameArgs};

/// The options of `solver solve-preflop`.
#[derive(Debug, ClapArgs)]
pub struct Args {
    #[command(flatten)]
    pub game: GameArgs,

    /// Play on hand categories, 9 buckets a street, instead of the bucket files: for tests
    #[arg(long, conflicts_with = "buckets")]
    pub categories: bool,

    /// The iterations to run
    #[arg(long, value_name = "N", default_value = "10000000", value_parser = parse_count)]
    pub iterations: u64,

    /// The threads to solve on; one thread gives the same result every run, more do not
    /// [default: all the machine offers]
    #[arg(long, value_name = "N", value_parser = parse_count)]
    pub threads: Option<u64>,

    /// The seed of every draw
    #[arg(long, value_name = "N", default_value_t = SolveParams::default().seed)]
    pub seed: u64,

    /// Iterations in an epoch, at whose end the sums are discounted
    #[arg(long, value_name = "N", default_value = "1000000", value_parser = parse_count)]
    pub discount_every: u64,

    /// Epochs whose end discounts; after them the sums are plain
    #[arg(long, value_name = "N", default_value_t = SolveParams::default().discount_epochs)]
    pub discount_epochs: u64,

    /// Run the strategy pass on every Nth iteration
    #[arg(long, value_name = "N", default_value = "1", value_parser = parse_count)]
    pub strategy_interval: u64,

    /// Print a row every this many iterations
    #[arg(long, value_name = "N", default_value = "1000000", value_parser = parse_count)]
    pub report_every: u64,

    /// Refuse a game whose memory estimate is over this many gigabytes (10^9 bytes)
    #[arg(long, value_name = "GB", default_value = "10", value_parser = parse_gigabytes)]
    pub max_memory: u64,
}

/// A whole number of at least 1, with commas or underscores allowed: `10,000,000`.
pub fn parse_count(text: &str) -> Result<u64, String> {
    match text.trim().replace(['_', ','], "").parse::<u64>() {
        Ok(0) | Err(_) => Err("give a whole number of at least 1, such as 1000000".to_string()),
        Ok(count) => Ok(count),
    }
}

/// The abstraction a solve plays on: the bucket files, or hand categories for tests.
pub fn abstraction(args: &GameArgs, categories: bool) -> Result<Box<dyn CardAbstraction>> {
    if categories {
        return Ok(Box::new(HandCategories));
    }
    let files = BucketFiles::open(&args.buckets)?;
    Ok(Box::new(files))
}

pub fn run(args: &Args) -> Result<()> {
    let input = preflop_input::load_config(&args.game.config)?;
    let config = &input.config;
    let abstraction = abstraction(&args.game, args.categories)?;
    let buckets = Street::ALL.map(|street| abstraction.buckets(street));
    let params = SolveParams {
        seed: args.seed,
        discount_every: args.discount_every,
        discount_epochs: args.discount_epochs,
        strategy_interval: args.strategy_interval,
    };
    let threads_used = args
        .threads
        .unwrap_or_else(|| rayon::current_num_threads() as u64);

    field(
        "Config",
        format!(
            "{}, from {}: {}",
            config.name,
            input.path.display(),
            config.description
        ),
    );
    let source = if args.categories {
        "hand categories, for tests".to_string()
    } else {
        format!("the files in {}", args.game.buckets.display())
    };
    field(
        "Buckets",
        format!(
            "{} on the flop, {} on the turn and {} on the river, from {source}",
            buckets[0], buckets[1], buckets[2]
        ),
    );
    let start = Instant::now();
    let game = match Game::new(config, buckets, args.max_memory) {
        Ok(game) => game,
        Err(error) => bail!("{error}; see `solver estimate-preflop`, or raise --max-memory"),
    };
    let size = game.size();
    field(
        "Game",
        format!(
            "{} nodes; {} regrets and {} strategy sums; {} by the estimate; built in {}",
            thousands(size.nodes),
            thousands(size.regrets),
            thousands(size.strategy),
            bytes(game.memory().total()),
            duration(start.elapsed())
        ),
    );
    let mut solver = Solver::new(&game, abstraction.as_ref(), params)?;
    field(
        "Solve",
        format!(
            "{} iterations on {}, seed {}; epochs of {} iterations, the first {} discounted; \
             the strategy pass every {}",
            thousands(args.iterations),
            threads(threads_used),
            params.seed,
            thousands(params.discount_every),
            params.discount_epochs,
            match params.strategy_interval {
                1 => "iteration".to_string(),
                n => format!("{} iterations", thousands(n)),
            }
        ),
    );
    println!();
    println!(
        "{:>13}  {:>10}  {:>12}",
        "iterations", "elapsed", "per second"
    );
    let start = Instant::now();
    while solver.iterations() < args.iterations {
        let block = args.report_every.min(args.iterations - solver.iterations());
        solver.run(block, threads_used as usize);
        let elapsed = start.elapsed();
        println!(
            "{:>13}  {:>10}  {:>12}",
            thousands(solver.iterations()),
            duration(elapsed),
            thousands((solver.iterations() as f64 / elapsed.as_secs_f64().max(1e-9)) as u64)
        );
    }
    let elapsed = start.elapsed();
    println!();
    field(
        "Done",
        format!(
            "{} iterations in {}, {} a second",
            thousands(solver.iterations()),
            duration(elapsed),
            thousands((solver.iterations() as f64 / elapsed.as_secs_f64().max(1e-9)) as u64)
        ),
    );
    match peak_resident_bytes() {
        Some(peak) => field(
            "Peak memory",
            format!(
                "{} resident, the bucket files' mapped pages included",
                bytes(peak)
            ),
        ),
        None => field(
            "Peak memory",
            "unknown: the operating system does not report it",
        ),
    }
    Ok(())
}
