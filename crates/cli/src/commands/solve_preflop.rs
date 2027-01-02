//! `solver solve-preflop`: solves a config's abstracted game with Monte Carlo CFR.
//!
//! It prints the config, the bucket files and the game's size, refuses a game whose memory
//! estimate is over the limit, then runs the iterations, printing a row every `--report-every`
//! iterations, and ends with the time, the speed and the peak memory.
//!
//! It writes a checkpoint to `--checkpoint-dir` every `--checkpoint-minutes`, on time however
//! slow an iteration is, since the solver stops between iterations when one is due; every
//! `--checkpoint-every` iterations if given, and at the end, keeping the last two
//! (`pk_preflop::checkpoint`). `--resume` loads the newest whole one and runs on to
//! `--iterations` in all. A folder that already holds checkpoints is not written to without
//! `--resume`, so that one run's checkpoints are never mixed with another's. Beside each
//! checkpoint it writes the strategy file of the same iterations,
//! `strategy-<iterations>.json.zst`, and prints how far the strategy moved since the last one
//! (`pk_preflop::export`); it then removes the strategy files beside checkpoints no longer kept,
//! except the first of each decade of iterations (DECISIONS P110).
//!
//! Given `--stop-file`, it looks for that file every second, and once it is there stops between
//! iterations, writes a checkpoint, removes the file and ends, as AWS's spot interruption
//! notice asks (DECISIONS P115). A file there before the solve starts is refused.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use clap::Args as ClapArgs;
use pk_game::Street;
use pk_postflop::peak_resident_bytes;
use pk_preflop::checkpoint;
use pk_preflop::{
    BucketFiles, CardAbstraction, Game, HandCategories, SolveParams, Solver, StrategyFile,
    change_since, export,
};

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

    /// The folder of the solve's checkpoints, made if missing [default: runs/preflop-<config>]
    #[arg(long, value_name = "FOLDER", help_heading = "Checkpoints")]
    pub checkpoint_dir: Option<PathBuf>,

    /// Write a checkpoint every this many minutes, and at the end
    #[arg(
        long,
        value_name = "MINUTES",
        default_value = "20",
        value_parser = parse_minutes,
        help_heading = "Checkpoints"
    )]
    pub checkpoint_minutes: f64,

    /// Also write a checkpoint every this many iterations
    #[arg(long, value_name = "N", value_parser = parse_count, help_heading = "Checkpoints")]
    pub checkpoint_every: Option<u64>,

    /// Resume from the newest whole checkpoint in the folder; --iterations is then the total
    #[arg(long, help_heading = "Checkpoints")]
    pub resume: bool,

    /// Write no checkpoint
    #[arg(
        long,
        conflicts_with_all = ["checkpoint_dir", "checkpoint_every", "resume", "stop_file"],
        help_heading = "Checkpoints"
    )]
    pub no_checkpoints: bool,

    /// Once this file appears, stop within a second, write a checkpoint, remove the file and end
    #[arg(long, value_name = "FILE", help_heading = "Checkpoints")]
    pub stop_file: Option<PathBuf>,
}

/// How often `--stop-file` is looked for.
const STOP_POLL: Duration = Duration::from_secs(1);

fn parse_minutes(text: &str) -> Result<f64, String> {
    match text.trim().parse::<f64>() {
        Ok(minutes) if minutes.is_finite() && minutes > 0.0 => Ok(minutes),
        _ => Err("give a number of minutes, more than 0, such as 20 or 0.5".to_string()),
    }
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
    if let Some(stop) = &args.stop_file
        && stop.exists()
    {
        bail!(
            "the stop file {} is there already, so the solve would stop at once; remove it",
            stop.display()
        );
    }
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
    let dir = (!args.no_checkpoints).then(|| {
        args.checkpoint_dir.clone().unwrap_or_else(|| {
            PathBuf::from("runs").join(format!("preflop-{}", config.name.to_ascii_lowercase()))
        })
    });
    let mut before = Duration::ZERO;
    // The iterations of the newest checkpoint on disk, which a stop need not write again.
    let mut saved = None;
    if let Some(dir) = &dir {
        if args.resume {
            let Some(resumed) = checkpoint::resume(&mut solver, dir)? else {
                bail!(
                    "there is no checkpoint in {} to resume; run without --resume to start a solve",
                    dir.display()
                );
            };
            for (path, reason) in &resumed.skipped {
                field("Skipped", format!("{}: {reason}", path.display()));
            }
            field(
                "Resumed",
                format!(
                    "from {} at {} iterations, after {}",
                    resumed.path.display(),
                    thousands(resumed.iterations),
                    duration(resumed.elapsed)
                ),
            );
            before = resumed.elapsed;
            saved = Some(resumed.iterations);
        } else if let Some((_, newest)) = checkpoint::list(dir)?.first() {
            bail!(
                "{} already holds checkpoints, the newest {}; resume that solve with --resume, \
                 or give another --checkpoint-dir",
                dir.display(),
                newest.display()
            );
        }
    }
    let mut solve = format!(
        "{} iterations on {}, seed {}; epochs of {} iterations, the first {} discounted; the \
         strategy pass every {}",
        thousands(args.iterations),
        threads(threads_used),
        params.seed,
        thousands(params.discount_every),
        params.discount_epochs,
        match params.strategy_interval {
            1 => "iteration".to_string(),
            n => format!("{} iterations", thousands(n)),
        }
    );
    if args.resume {
        solve = format!("to {solve}");
    }
    field("Solve", solve);
    if let Some(dir) = &dir {
        let mut when = format!("every {} minutes", args.checkpoint_minutes);
        if let Some(every) = args.checkpoint_every {
            when.push_str(&format!(" and every {} iterations", thousands(every)));
        }
        field(
            "Checkpoints",
            format!(
                "to {}, {when} and at the end, keeping the last {}",
                dir.display(),
                checkpoint::KEEP
            ),
        );
    }
    if let Some(stop) = &args.stop_file {
        field(
            "Stop file",
            format!(
                "{}: once it appears, the solve stops with a checkpoint",
                stop.display()
            ),
        );
    }
    println!();
    println!(
        "{:>13}  {:>10}  {:>12}",
        "iterations", "elapsed", "per second"
    );
    let start = Instant::now();
    let first = solver.iterations();
    let mut last_checkpoint = Instant::now();
    // The strategy file at the last checkpoint, for the change since it (DECISIONS P110): read
    // back a decision at a time, against the solver, when the next checkpoint is written.
    let mut previous: Option<std::path::PathBuf> = dir
        .as_ref()
        .and_then(|dir| StrategyFile::find_in(dir, solver.iterations()));
    let save =
        |solver: &Solver, dir: &PathBuf, previous: &mut Option<std::path::PathBuf>| -> Result<()> {
            let started = Instant::now();
            let path = checkpoint::save(solver, dir, before + start.elapsed())?;
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let strategy = StrategyFile::write(solver, dir)?;
            let strategy_size = std::fs::metadata(&strategy).map(|m| m.len()).unwrap_or(0);
            // A change that cannot be read is said, and the solve goes on: its checkpoint and its
            // strategy are written.
            let change = match previous.as_deref().map(|last| change_since(last, solver)) {
                Some(Ok(change)) => format!(
                    "; the strategy {:.4} from {}'s",
                    change.mean,
                    thousands(change.iterations)
                ),
                Some(Err(error)) => format!("; no change since the last: {error}"),
                None => String::new(),
            };
            export::prune(dir)?;
            println!(
                "{:>13}  checkpoint {}, {}, and its strategy, {}, written in {}{change}",
                "",
                path.display(),
                bytes(size),
                bytes(strategy_size),
                duration(started.elapsed())
            );
            *previous = Some(strategy);
            Ok(())
        };
    let stop_requested = || args.stop_file.as_deref().is_some_and(Path::exists);
    let mut stopped = false;
    while solver.iterations() < args.iterations {
        if stop_requested() {
            stopped = true;
            break;
        }
        let at = solver.iterations();
        let mut stop = args
            .iterations
            .min((at / args.report_every + 1) * args.report_every);
        if let Some(every) = args.checkpoint_every {
            stop = stop.min((at / every + 1) * every);
        }
        // The solver stops between iterations once the next timed checkpoint is due, so that
        // checkpoints keep their time however slow an iteration is, and each second if there
        // is a stop file to look for. A run stopped and carried on is the run in one.
        let interval = Duration::from_secs_f64(60.0 * args.checkpoint_minutes);
        let mut deadline = dir.as_ref().map(|_| last_checkpoint + interval);
        if args.stop_file.is_some() {
            let poll = Instant::now() + STOP_POLL;
            deadline = Some(deadline.map_or(poll, |due| due.min(poll)));
        }
        solver.run_until(stop - at, threads_used as usize, deadline);
        let elapsed = start.elapsed();
        let done = solver.iterations();
        if done.is_multiple_of(args.report_every) || done == args.iterations {
            println!(
                "{:>13}  {:>10}  {:>12}",
                thousands(done),
                duration(before + elapsed),
                thousands(((done - first) as f64 / elapsed.as_secs_f64().max(1e-9)) as u64)
            );
        }
        let due_by_count = args
            .checkpoint_every
            .is_some_and(|every| done.is_multiple_of(every));
        let due_by_time = last_checkpoint.elapsed() >= interval;
        if let Some(dir) = &dir
            && done < args.iterations
            && (due_by_count || due_by_time)
        {
            save(&solver, dir, &mut previous)?;
            saved = Some(done);
            last_checkpoint = Instant::now();
        }
    }
    if let Some(dir) = &dir
        && saved != Some(solver.iterations())
    {
        save(&solver, dir, &mut previous)?;
    }
    let elapsed = start.elapsed();
    println!();
    if let Some(stop) = args.stop_file.as_ref().filter(|_| stopped) {
        // The checkpoint is written, so the request is answered.
        if let Err(error) = std::fs::remove_file(stop)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            bail!("could not remove the stop file {}: {error}", stop.display());
        }
        field(
            "Stopped",
            format!(
                "{} appeared, so the solve stopped at {} of {} iterations and removed it; run \
                 again with --resume to go on",
                stop.display(),
                thousands(solver.iterations()),
                thousands(args.iterations)
            ),
        );
    }
    field(
        if stopped { "Ran" } else { "Done" },
        format!(
            "{} iterations in {}, {} a second",
            thousands(solver.iterations()),
            duration(before + elapsed),
            thousands(
                ((solver.iterations() - first) as f64 / elapsed.as_secs_f64().max(1e-9)) as u64
            )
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
