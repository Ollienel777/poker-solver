//! Runs `solver build-buckets` as a user would: the options it refuses, a file built once and
//! then found up to date, and the same file again from another number of threads.
//!
//! M6's gate, `the_gate_buckets_are_the_same_twice_and_pass_the_spot_checks`, builds every street
//! twice and checks the buckets of sets and of nut flush draws, and is slow.

use std::path::Path;

use pk_abstraction::histograms::hand_histogram;
use pk_abstraction::{BucketFile, EQUITY_SCALE, RiverEquity};
use pk_core::{CardSet, Category, Combo, HandIndexer, evaluate};

mod common;

use common::*;

/// The hash a build printed on its `Saved` line.
fn saved_hash(run: &Run) -> String {
    run.line("Saved")
        .rsplit(' ')
        .next()
        .expect("the line ends with the hash")
        .to_string()
}

#[test]
fn bins_on_the_river_and_an_unknown_street_are_refused() {
    let out = scratch("buckets-refused");
    let run = solver(&[
        "build-buckets",
        "--street",
        "river",
        "--bins",
        "50",
        "--out",
        arg(&out),
    ]);
    assert_eq!(
        run.failed(1),
        "--bins is for the flop and the turn: the river's buckets cluster each hand's equity \
         itself"
    );
    let run = solver(&["build-buckets", "--street", "preflop"]);
    assert!(run.failed(2).contains("give flop, turn or river"));
    assert!(!out.join("river.pkb").exists());
}

/// The river built, found up to date, built again on 3 threads to the same hash, and built again
/// when a parameter changes.
#[test]
#[ignore = "slow"]
fn the_river_is_built_once_and_the_same_on_any_number_of_threads() {
    let out = scratch("buckets-river");
    let build = |extra: &[&str]| {
        let mut args = vec!["build-buckets", "--street", "river", "--out", arg(&out)];
        args.extend(extra);
        solver(&args).succeeded()
    };
    let first = build(&[]);
    assert!(
        first
            .line("Clustered")
            .starts_with("Clustered    200 buckets in ")
    );
    let hash = saved_hash(&first);
    let file = out.join("river.pkb");
    assert_eq!(
        std::fs::metadata(&file).unwrap().len(),
        72 + 2 * 123_156_254
    );

    let again = build(&[]);
    assert!(again.line("Up to date").contains(&hash));
    assert!(!again.stdout.contains("Saved"));

    let forced = build(&["--force", "--threads", "3"]);
    assert!(forced.line("Threads").ends_with("3 threads"));
    assert_eq!(saved_hash(&forced), hash);

    let reseeded = build(&["--seed", "2"]);
    assert!(
        reseeded
            .line("Rebuilding")
            .ends_with("was built with 1 as its seed rather than 2"),
        "{}",
        reseeded.stdout
    );
    assert!(Path::new(&file).exists());
}

// ---------------------------------------------------------------------------------------------
// M6's gate

/// A hand on a spot-check board: its bucket, its exact mean equity against a random hand over the
/// runouts, what it makes now, and whether it draws to a flush.
struct Hand {
    combo: Combo,
    bucket: u16,
    mean: f64,
    category: Category,
    flush_draw: bool,
}

/// Every hand that `board` leaves, read from `file`, with its mean equity from the river table.
fn hands_on(file: &BucketFile, river: &RiverEquity, board: &str) -> Vec<Hand> {
    let board: CardSet = board.parse().unwrap();
    let rivers = HandIndexer::hold_em(5);
    Combo::all()
        .filter(|combo| !combo.intersects(board))
        .map(|combo| {
            let hole = combo.cards();
            let mean = if board.len() == 5 {
                river.equity(rivers.index(&[hole, board]))
            } else {
                let (mut total, mut runouts) = (0u64, 0u64);
                let mut histogram = vec![0; 2];
                hand_histogram(hole, board, &mut histogram, |full| {
                    let count = river.count(rivers.index(&[hole, full]));
                    total += u64::from(count);
                    runouts += 1;
                    count
                });
                total as f64 / runouts as f64 / f64::from(EQUITY_SCALE)
            };
            let category = evaluate(board | hole).category();
            let most_of_a_suit = (0..4u8)
                .map(|suit| (board | hole).iter().filter(|c| c.suit() == suit).count())
                .max()
                .unwrap();
            Hand {
                combo,
                bucket: file.bucket_of(hole, board),
                mean,
                category,
                flush_draw: most_of_a_suit == 4 && category < Category::Flush,
            }
        })
        .collect()
}

/// The hands whose combo is one of `names`, as `KhKd`, in that order.
fn named<'a>(hands: &'a [Hand], names: &[&str]) -> Vec<&'a Hand> {
    names
        .iter()
        .map(|name| {
            let combo: Combo = name.parse().unwrap();
            hands.iter().find(|hand| hand.combo == combo).unwrap()
        })
        .collect()
}

fn print_hands(hands: &[&Hand]) {
    for hand in hands {
        println!(
            "  {} bucket {:>3}, equity {:.4}, {:?}{}",
            hand.combo,
            hand.bucket,
            hand.mean,
            hand.category,
            if hand.flush_draw {
                " and a flush draw"
            } else {
                ""
            }
        );
    }
}

/// Every combo of a pair of one of `ranks` that makes a set on `board`: they must share a bucket
/// or sit in adjacent ones.
fn check_sets(street: &str, file: &BucketFile, river: &RiverEquity, board: &str, ranks: &str) {
    let hands = hands_on(file, river, board);
    let sets: Vec<&Hand> = hands
        .iter()
        .filter(|hand| {
            hand.category == Category::ThreeOfAKind
                && hand.combo.lo().rank() == hand.combo.hi().rank()
                && ranks.contains(&hand.combo.to_string()[..1])
        })
        .collect();
    println!("{street} {board}: the sets");
    print_hands(&sets);
    let low = sets.iter().map(|hand| hand.bucket).min().unwrap();
    let high = sets.iter().map(|hand| hand.bucket).max().unwrap();
    assert!(high - low <= 1, "the sets span buckets {low} to {high}");
}

/// The nut flush draws `draws` on a two-tone `board`: no bucket that holds one holds a hand of the
/// board without a flush draw, so in particular none of the made hands at the draws' equity.
fn check_flush_draws(
    street: &str,
    file: &BucketFile,
    river: &RiverEquity,
    board: &str,
    draws: &[&str],
) {
    let hands = hands_on(file, river, board);
    let draws = named(&hands, draws);
    println!("{street} {board}: the nut flush draws");
    print_hands(&draws);
    let mut buckets: Vec<u16> = draws.iter().map(|hand| hand.bucket).collect();
    buckets.sort();
    buckets.dedup();
    let low = draws
        .iter()
        .map(|hand| hand.mean)
        .fold(f64::INFINITY, f64::min);
    let high = draws.iter().map(|hand| hand.mean).fold(0.0, f64::max);
    let mut peers: Vec<u16> = hands
        .iter()
        .filter(|hand| {
            hand.category >= Category::Pair
                && !hand.flush_draw
                && (low - 0.01..=high + 0.01).contains(&hand.mean)
        })
        .map(|hand| hand.bucket)
        .collect();
    let made = peers.len();
    peers.sort();
    peers.dedup();
    println!(
        "  {} draws in buckets {buckets:?}; the {made} made hands without a flush draw at an \
         equity of {:.3} to {:.3} in buckets {peers:?}",
        draws.len(),
        low - 0.01,
        high + 0.01
    );
    for bucket in &buckets {
        let others: Vec<String> = hands
            .iter()
            .filter(|hand| hand.bucket == *bucket && !hand.flush_draw)
            .map(|hand| hand.combo.to_string())
            .collect();
        assert!(others.is_empty(), "bucket {bucket} also holds {others:?}");
        assert!(!peers.contains(bucket), "bucket {bucket} holds a made hand");
    }
}

/// M6's gate: each street built twice, on all the machine's threads and then on 8, to the same
/// hash and the same bytes, with its buckets and build time; then the spot checks on the sets of
/// Ks7d2c, its turn and its river, and on the nut flush draws of two-tone Ks7s2d and its turn.
#[test]
#[ignore = "slow"]
fn the_gate_buckets_are_the_same_twice_and_pass_the_spot_checks() {
    let runs = [scratch("buckets-gate-1"), scratch("buckets-gate-2")];
    let mut summary = Vec::new();
    for street in ["river", "flop", "turn"] {
        let build = |out: &Path, threads: &[&str]| {
            let mut args = vec!["build-buckets", "--street", street, "--out", arg(out)];
            args.extend(threads);
            solver(&args).succeeded()
        };
        let first = build(&runs[0], &[]);
        let second = build(&runs[1], &["--threads", "8"]);
        assert_eq!(saved_hash(&first), saved_hash(&second));
        let file = format!("{street}.pkb");
        assert!(
            std::fs::read(runs[0].join(&file)).unwrap()
                == std::fs::read(runs[1].join(&file)).unwrap(),
            "the two {street} files differ"
        );
        for run in [&first, &second] {
            summary.push(format!(
                "{street} on {}: {}; built {}",
                run.line("Threads")["Threads".len()..].trim(),
                run.line("Clustered")["Clustered".len()..].trim(),
                run.line("Built")["Built".len()..].trim()
            ));
        }
        summary.push(format!(
            "{street}: saved {}",
            first.line("Saved")["Saved".len()..].trim()
        ));
    }
    println!("The builds:");
    for line in &summary {
        println!("  {line}");
    }

    let open = |street: &str| BucketFile::open(&runs[0].join(format!("{street}.pkb"))).unwrap();
    let (flop, turn, river_file) = (open("flop"), open("turn"), open("river"));
    let river = RiverEquity::build(&|_| {});
    check_sets("flop", &flop, &river, "Ks7d2c", "K72");
    check_sets("turn", &turn, &river, "Ks7d2c9h", "K972");

    // On the river a bucket is a band of equity, so the sets, each of its own strength, rise with
    // their rank, and the top set is the nuts, in the top bucket.
    let hands = hands_on(&river_file, &river, "Ks7d2c9h3s");
    let sets = named(&hands, &["2h2d", "3h3d", "7h7c", "9d9c", "KhKd"]);
    println!("river Ks7d2c9h3s: the sets");
    print_hands(&sets);
    assert!(sets.windows(2).all(|pair| pair[0].bucket <= pair[1].bucket));
    assert_eq!(sets[4].mean, 1.0);
    assert_eq!(usize::from(sets[4].bucket), river_file.header().buckets - 1);

    let draws = [
        "As3s", "As4s", "As5s", "As6s", "As8s", "As9s", "AsTs", "AsJs", "AsQs",
    ];
    check_flush_draws("flop", &flop, &river, "Ks7s2d", &draws);
    let turn_draws: Vec<&str> = draws.iter().copied().filter(|&d| d != "As9s").collect();
    check_flush_draws("turn", &turn, &river, "Ks7s2d9h", &turn_draws);
}
