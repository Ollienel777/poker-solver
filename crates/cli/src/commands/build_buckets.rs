//! `solver build-buckets`: builds one street's bucket table and writes it to the bucket folder,
//! unless the file there was built with the same parameters and is whole.
//!
//! It prints the street and the parameters, a line as each step of the build ends, a row for each
//! iteration of k-means, how the clustering went, and where the file went with its hash.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::Args as ClapArgs;
use pk_abstraction::buckets::{DEFAULT_BUCKETS, DEFAULT_ITERATIONS, DEFAULT_SEED};
use pk_abstraction::histograms::runouts;
use pk_abstraction::kmeans::MAX_CLUSTERS;
use pk_abstraction::{
    BucketFile, BucketParams, DEFAULT_BINS, EQUITY_SCALE, Progress, Street, build,
};
use pk_postflop::peak_resident_bytes;

use crate::format::{bytes, duration, field, thousands, threads};

/// The options of `solver build-buckets`.
#[derive(Debug, ClapArgs)]
pub struct Args {
    /// The street to bucket: flop, turn or river
    #[arg(long, value_name = "STREET", value_parser = parse_street)]
    pub street: Street,

    /// The number of buckets
    #[arg(long, value_name = "N", default_value_t = DEFAULT_BUCKETS, value_parser = parse_buckets)]
    pub buckets: usize,

    /// The bins of each hand's equity histogram, on the flop and the turn [default: 50]
    #[arg(long, value_name = "N", value_parser = parse_bins)]
    pub bins: Option<usize>,

    /// The most iterations of k-means
    #[arg(
        long,
        value_name = "N",
        default_value_t = DEFAULT_ITERATIONS,
        value_parser = parse_iterations
    )]
    pub iterations: usize,

    /// The seed of k-means++'s draws
    #[arg(long, value_name = "N", default_value_t = DEFAULT_SEED)]
    pub seed: u64,

    /// The folder of the bucket files, where this street's is `<street>.pkb`; made if missing
    #[arg(long, value_name = "FOLDER", default_value = "buckets")]
    pub out: PathBuf,

    /// The threads to build on; the buckets are the same for every count [default: all the
    /// machine offers]
    #[arg(long, value_name = "N", value_parser = parse_threads)]
    pub threads: Option<usize>,

    /// Build again even if the file was built with these parameters
    #[arg(long)]
    pub force: bool,
}

fn parse_street(text: &str) -> Result<Street, String> {
    Street::ALL
        .into_iter()
        .find(|street| street.name() == text.trim().to_ascii_lowercase())
        .ok_or_else(|| "give flop, turn or river".to_string())
}

fn parse_buckets(text: &str) -> Result<usize, String> {
    match text.trim().parse::<usize>() {
        Ok(buckets) if (1..=MAX_CLUSTERS).contains(&buckets) => Ok(buckets),
        _ => Err(format!(
            "give a number of buckets from 1 to {MAX_CLUSTERS}, such as 200"
        )),
    }
}

fn parse_bins(text: &str) -> Result<usize, String> {
    match text.trim().parse::<usize>() {
        Ok(bins) if (2..=1_000).contains(&bins) => Ok(bins),
        _ => Err("give a number of bins from 2 to 1000, such as 50".to_string()),
    }
}

fn parse_iterations(text: &str) -> Result<usize, String> {
    match text.trim().parse::<usize>() {
        Ok(iterations) if iterations > 0 => Ok(iterations),
        _ => Err("give a number of iterations, 1 or more, such as 100".to_string()),
    }
}

fn parse_threads(text: &str) -> Result<usize, String> {
    match text.trim().parse::<usize>() {
        Ok(0) => Err("a build runs on 1 thread or more".to_string()),
        Ok(threads) => Ok(threads),
        Err(_) => Err("give a number of threads, such as 1 or 8".to_string()),
    }
}

impl Args {
    /// The build's parameters.
    pub fn params(&self) -> Result<BucketParams> {
        if self.street == Street::River && self.bins.is_some() {
            bail!(
                "--bins is for the flop and the turn: the river's buckets cluster each hand's \
                 equity itself"
            );
        }
        Ok(BucketParams {
            street: self.street,
            buckets: self.buckets,
            bins: self.bins.unwrap_or(DEFAULT_BINS),
            max_iterations: self.iterations,
            seed: self.seed,
        }
        .normalized())
    }

    /// Where the street's file goes.
    pub fn path(&self) -> PathBuf {
        self.out.join(format!("{}.pkb", self.street))
    }
}

pub fn run(args: &Args) -> Result<()> {
    let params = args.params()?;
    let path = args.path();
    if !args.force && up_to_date(&path, &params) {
        return Ok(());
    }
    std::fs::create_dir_all(&args.out).with_context(|| {
        format!(
            "could not make the bucket folder `{}`; give another with --out",
            args.out.display()
        )
    })?;

    let street = params.street;
    let hands = street.indexer().size(1);
    field(
        "Street",
        format!(
            "the {street}: {} hands up to suit relabelling",
            thousands(hands)
        ),
    );
    let method = match street {
        Street::River => "by k-means on each hand's equity".to_string(),
        _ => format!(
            "by k-means on equity histograms of {} bins over the {} runouts",
            params.bins,
            thousands(u64::from(runouts(street.board_cards())))
        ),
    };
    field(
        "Buckets",
        format!(
            "{}, {method}, at most {} iterations, seed {}",
            params.buckets, params.max_iterations, params.seed
        ),
    );
    field("File", format!("`{}`", path.display()));
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(args.threads.unwrap_or(0))
        .build()
        .context("could not start the build's threads")?;
    field("Threads", threads(pool.current_num_threads() as u64));
    println!();

    // Distances between rows, in their units, over this scale are earth mover's distances in
    // equity.
    let scale = match street {
        Street::River => f64::from(EQUITY_SCALE),
        _ => f64::from(runouts(street.board_cards())) * params.bins as f64,
    };
    let start = Instant::now();
    let printer = Printer::new(scale);
    let table = pool.install(|| build(&params, &|progress| printer.print(progress)));
    let built = start.elapsed();

    let header = table.header();
    println!();
    let state = if header.converged {
        "converged: the last moved no hand".to_string()
    } else {
        "not converged".to_string()
    };
    field(
        "Clustered",
        format!(
            "{} buckets in {} iterations, {state}; a hand is {:.5} of equity from its bucket's \
             centre on average, by earth mover's distance",
            header.buckets, header.iterations, header.mean_distance
        ),
    );
    let memory = peak_resident_bytes().map_or_else(
        || "the peak memory unknown".to_string(),
        |peak| format!("{} resident at the most", bytes(peak)),
    );
    field("Built", format!("in {}, {memory}", duration(built)));

    let start = Instant::now();
    let written = table.save(&path)?;
    field(
        "Saved",
        format!(
            "`{}`, {} in {}; hash {:016x}",
            path.display(),
            bytes(written),
            duration(start.elapsed()),
            header.hash
        ),
    );
    Ok(())
}

/// Whether the file at `path` was built with `params` and is whole, saying so; or, if a file is
/// there, why it is built again.
fn up_to_date(path: &Path, params: &BucketParams) -> bool {
    if !path.exists() {
        return false;
    }
    let why = match BucketFile::open(path) {
        Ok(file) if file.header().params == *params => match file.verify() {
            Ok(()) => {
                field(
                    "Up to date",
                    format!(
                        "`{}` was built with these parameters and its buckets match its hash \
                         {:016x}; pass --force to build it again",
                        path.display(),
                        file.header().hash
                    ),
                );
                return true;
            }
            Err(error) => error.to_string(),
        },
        Ok(file) => {
            let old = file.header().params;
            format!(
                "`{}` was built with {}",
                path.display(),
                differences(&old, params)
            )
        }
        Err(error) => error.to_string(),
    };
    field("Rebuilding", why);
    false
}

/// The parameters in which `old` differs from `new`, as `200 buckets rather than 100`.
fn differences(old: &BucketParams, new: &BucketParams) -> String {
    let mut differences = Vec::new();
    let mut compare = |name: &str, old: String, new: String| {
        if old != new {
            differences.push(format!("{old} {name} rather than {new}"));
        }
    };
    compare("buckets", old.buckets.to_string(), new.buckets.to_string());
    compare("bins", old.bins.to_string(), new.bins.to_string());
    compare(
        "iterations at the most",
        old.max_iterations.to_string(),
        new.max_iterations.to_string(),
    );
    compare("as its seed", old.seed.to_string(), new.seed.to_string());
    crate::format::list(&differences)
}

/// Prints a build's progress: a line as each step ends, and a row for each iteration.
struct Printer {
    scale: f64,
    state: Mutex<PrinterState>,
}

struct PrinterState {
    /// When the step under way began.
    step: Instant,
    /// The centres seeded so far, and when the last was.
    centres: usize,
    seeded: Instant,
}

impl Printer {
    fn new(scale: f64) -> Printer {
        Printer {
            scale,
            state: Mutex::new(PrinterState {
                step: Instant::now(),
                centres: 0,
                seeded: Instant::now(),
            }),
        }
    }

    fn print(&self, progress: Progress) {
        let mut state = self.state.lock().expect("printing does not panic");
        match progress {
            Progress::RiverEquity { boards, total } if boards == total => {
                field(
                    "River table",
                    format!(
                        "each hand's equity on {} boards up to suit relabelling, in {}",
                        thousands(total),
                        duration(state.step.elapsed())
                    ),
                );
                state.step = Instant::now();
            }
            Progress::Histograms { hands, total, .. } if hands == total => {
                field(
                    "Histograms",
                    format!(
                        "of {} hands in {}",
                        thousands(total),
                        duration(state.step.elapsed())
                    ),
                );
                state.step = Instant::now();
            }
            Progress::Seeding { centres, .. } => {
                state.centres = centres;
                state.seeded = Instant::now();
            }
            Progress::Iteration {
                iteration,
                moved,
                cost,
            } => {
                if iteration == 1 {
                    field(
                        "Seeded",
                        format!(
                            "{} centres by k-means++ in {}",
                            state.centres,
                            duration(state.seeded - state.step)
                        ),
                    );
                    // The iterations' times count from the end of the seeding.
                    state.step = state.seeded;
                    println!();
                    println!(
                        "{:>10}  {:>12}  {:>14}  {:>10}",
                        "iteration", "hands moved", "mean distance", "elapsed"
                    );
                }
                println!(
                    "{:>10}  {:>12}  {:>14.5}  {:>10}",
                    iteration,
                    thousands(moved),
                    cost / self.scale,
                    duration(state.step.elapsed())
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(street: Street, bins: Option<usize>) -> Args {
        Args {
            street,
            buckets: 200,
            bins,
            iterations: 100,
            seed: 1,
            out: PathBuf::from("buckets"),
            threads: None,
            force: false,
        }
    }

    #[test]
    fn streets_buckets_and_bins_are_parsed_with_their_limits() {
        assert_eq!(parse_street("Turn"), Ok(Street::Turn));
        assert!(parse_street("preflop").is_err());
        assert_eq!(parse_buckets("200"), Ok(200));
        assert!(parse_buckets("0").is_err());
        assert!(parse_buckets("65537").is_err());
        assert!(parse_bins("1").is_err());
        assert!(parse_iterations("0").is_err());
        assert!(parse_threads("0").unwrap_err().contains("1 thread or more"));
    }

    #[test]
    fn bins_are_refused_on_the_river_and_defaulted_elsewhere() {
        assert!(args(Street::River, Some(50)).params().is_err());
        assert_eq!(args(Street::River, None).params().unwrap().bins, 0);
        assert_eq!(
            args(Street::Flop, None).params().unwrap().bins,
            DEFAULT_BINS
        );
        assert_eq!(args(Street::Turn, Some(30)).params().unwrap().bins, 30);
        assert_eq!(
            args(Street::Turn, None).path(),
            Path::new("buckets").join("turn.pkb")
        );
    }

    #[test]
    fn differences_name_each_parameter_that_changed() {
        let old = BucketParams::new(Street::Flop);
        let new = BucketParams {
            buckets: 100,
            seed: 7,
            ..old
        };
        assert_eq!(
            differences(&old, &new),
            "200 buckets rather than 100 and 1 as its seed rather than 7"
        );
    }
}
