//! Benchmarks for the preflop solver's iteration and its deal.
//!
//! - `iteration`: one iteration of [`Solver`] on one thread, every seat's strategy pass and
//!   regret pass, from a solver a few thousand iterations in, heads-up on `configs/hu.toml` and
//!   3-handed on `configs/a.toml` at 3 seats (SB, BB and BTN, 100bb, its rake). Each runs on the
//!   9 buckets of [`HandCategories`], which need no files, and on M6's bucket files when
//!   `buckets/` at the workspace's root holds them; without them those two are skipped with a
//!   note.
//! - `deal`: `Deal::draw` at 2, 3 and 8 seats: without an abstraction, what a strategy pass
//!   draws; with [`RanksOnly`], an abstraction that puts every hand in bucket 0, so that the
//!   deal adds each seat's hand rank and nothing else; with hand categories; and with the bucket
//!   files when they are there, what a regret pass draws on a real solve. Since #125 a deal looks
//!   a bucket up only when the walk reads it, so those rows no longer time a lookup; the rows
//!   marked "every bucket read" draw the deal and then read every seat's bucket on every
//!   street, the work the deal did before. The difference between such a row and ranks only is
//!   what looking every bucket up costs a deal, and between ranks only and no abstraction what
//!   the hand ranks do.
//!
//! `docs/BENCHMARKS.md` records the numbers. The solver is timed as the solve runs it, with
//! [`Solver::run`]: every timed call runs the next iteration, so the samples are of successive
//! iterations, each on its own deal, and criterion's estimate is their mean.
//!
//! ```text
//! cargo bench -p pk-preflop --bench iteration
//! cargo bench -p pk-preflop --bench iteration -- deal
//! ```

use std::hint::black_box;
use std::path::{Path, PathBuf};

use criterion::{Criterion, criterion_group, criterion_main};
use pk_core::CardSet;
use pk_game::GameConfig;
use pk_game::Street;
use pk_preflop::solve::Deal;
use pk_preflop::{BucketFiles, CardAbstraction, Game, HandCategories, SolveParams, Solver};
use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::SeedableRng;

/// The iterations run before any is timed, so that the strategies are no longer uniform.
const WARMUP: u64 = 5_000;

/// The seat counts `Deal::draw` is timed at: heads-up, 3-handed, and the full table of M8.
const DEAL_SEATS: [usize; 3] = [2, 3, 8];

fn workspace() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.ancestors().nth(2).unwrap().to_path_buf()
}

fn heads_up() -> GameConfig {
    GameConfig::load(workspace().join("configs/hu.toml")).unwrap()
}

/// Config A at 3 seats, as the 3-seat tests of `pk_preflop::game` build it.
fn three_handed() -> GameConfig {
    let text = std::fs::read_to_string(workspace().join("configs/a.toml")).unwrap();
    let text = text.replacen("players = 8", "players = 3", 1);
    let config = GameConfig::from_toml(&text).unwrap();
    assert_eq!(
        config.players, 3,
        "configs/a.toml no longer says `players = 8`"
    );
    config
}

/// Every hand in bucket 0 of 1 on every street: a deal with it computes the hand ranks a regret
/// pass needs and looks nothing up, which isolates the lookups' cost. Only `Deal::draw` uses it.
struct RanksOnly;

impl CardAbstraction for RanksOnly {
    fn buckets(&self, _street: Street) -> usize {
        1
    }

    fn bucket(&self, _street: Street, _hole: CardSet, _board: CardSet) -> u16 {
        0
    }

    fn fingerprint(&self) -> u64 {
        0
    }
}

/// M6's bucket files in `buckets/`, or `None`, with a note, when they are not all there.
fn bucket_files() -> Option<BucketFiles> {
    let dir = workspace().join("buckets");
    match BucketFiles::open(&dir) {
        Ok(files) => Some(files),
        Err(err) => {
            println!(
                "note: skipping the benchmarks on bucket files, since {} does not hold them: {err}",
                dir.display()
            );
            None
        }
    }
}

/// Times one iteration of the solve of `config` on `abstraction`, as `iteration/<name>`.
fn bench_iteration(
    c: &mut Criterion,
    name: &str,
    config: &GameConfig,
    abstraction: &dyn CardAbstraction,
) {
    let buckets = Street::ALL.map(|street| abstraction.buckets(street));
    let game = Game::new(config, buckets, Game::DEFAULT_MAX_MEMORY).unwrap();
    let params = SolveParams {
        discount_epochs: 0,
        ..SolveParams::default()
    };
    let mut solver = Solver::new(&game, abstraction, params).unwrap();
    solver.run(WARMUP, 1);
    let mut group = c.benchmark_group("iteration");
    group.bench_function(name, |b| b.iter(|| solver.run(1, 1)));
    group.finish();
}

/// Times `Deal::draw` at each of [`DEAL_SEATS`] on `abstraction`, as `deal/<seats> seats,
/// <name>`.
fn bench_deal(c: &mut Criterion, name: &str, abstraction: Option<&dyn CardAbstraction>) {
    let mut group = c.benchmark_group("deal");
    for seats in DEAL_SEATS {
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        group.bench_function(format!("{seats} seats, {name}"), |b| {
            b.iter(|| Deal::draw(&mut rng, black_box(seats), abstraction))
        });
    }
    group.finish();
}

/// Times `Deal::draw` and a read of every seat's bucket on every street, at each of
/// [`DEAL_SEATS`] on `abstraction`, as `deal/<seats> seats, <name>, every bucket read`: what a
/// deal cost before its lookups were lazy.
fn bench_eager_deal(c: &mut Criterion, name: &str, abstraction: &dyn CardAbstraction) {
    let mut group = c.benchmark_group("deal");
    for seats in DEAL_SEATS {
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        group.bench_function(format!("{seats} seats, {name}, every bucket read"), |b| {
            b.iter(|| {
                let deal = Deal::draw(&mut rng, black_box(seats), Some(abstraction));
                black_box(deal.look_up_every_bucket())
            })
        });
    }
    group.finish();
}

fn bench_preflop(c: &mut Criterion) {
    let files = bucket_files();
    let configs = [("heads-up", heads_up()), ("3-handed", three_handed())];
    for (name, config) in &configs {
        bench_iteration(c, &format!("{name}, categories"), config, &HandCategories);
        if let Some(files) = &files {
            bench_iteration(c, &format!("{name}, bucket files"), config, files);
        }
    }
    bench_deal(c, "no abstraction", None);
    bench_deal(c, "ranks only", Some(&RanksOnly));
    bench_deal(c, "categories", Some(&HandCategories));
    bench_eager_deal(c, "categories", &HandCategories);
    if let Some(files) = &files {
        bench_deal(c, "bucket files", Some(files));
        bench_eager_deal(c, "bucket files", files);
    }
}

criterion_group!(benches, bench_preflop);
criterion_main!(benches);
