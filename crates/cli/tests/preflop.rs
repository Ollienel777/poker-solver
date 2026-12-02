//! The preflop commands through the binary.

mod common;

use common::{Run, arg, scratch, solver};

/// The value of a report line: what follows its label, padded to 13 characters.
fn value<'a>(run: &'a Run, label: &str) -> &'a str {
    &run.line(label)[13..]
}

#[test]
fn estimate_preflop_counts_the_heads_up_game_and_says_a_solve_would_run() {
    let empty = scratch("estimate-preflop-hu");
    let run = solver(&[
        "estimate-preflop",
        "--config",
        "hu",
        "--buckets",
        arg(&empty),
    ])
    .succeeded();
    assert!(value(&run, "Config").starts_with("HU, from "));
    assert!(
        value(&run, "Buckets")
            .starts_with("200 a street, the default, assumed because the files could not be read")
    );
    assert_eq!(
        value(&run, "Preflop"),
        "10 decisions with 27 actions; 9 folds, 2 all-ins and 7 flops"
    );
    assert_eq!(value(&run, "Flops"), "7 heads-up");
    assert_eq!(
        value(&run, "Game"),
        "3,691 nodes; 652,163 regrets and 4,563 strategy sums"
    );
    assert!(
        run.stdout
            .contains("A solve would run: the game needs 2.8 MB")
    );
}

#[test]
fn estimate_preflop_says_an_8_handed_game_would_be_refused() {
    let empty = scratch("estimate-preflop-a");
    let run = solver(&[
        "estimate-preflop",
        "--config",
        "configs/a.toml",
        "--buckets",
        arg(&empty),
    ])
    .succeeded();
    assert_eq!(
        value(&run, "Flops"),
        "180,648 heads-up, 257,931 3-way, 202,385 4-way, 95,155 5-way, 27,019 6-way, 4,320 7-way \
         and 302 8-way"
    );
    assert!(run.stdout.contains(
        "A solve would be refused: the game needs 186.52 GB, more than the limit of 10.00 GB."
    ));
    // A limit as large as the estimate lets it run.
    let run = solver(&[
        "estimate-preflop",
        "--config",
        "a",
        "--buckets",
        arg(&empty),
        "--max-memory",
        "200",
    ])
    .succeeded();
    assert!(run.stdout.contains("A solve would run"));
}

#[test]
fn estimate_preflop_names_a_config_it_cannot_load() {
    let message = solver(&["estimate-preflop", "--config", "nosuch"]).failed(1);
    assert!(
        message.contains("could not load the config `nosuch`"),
        "{message}"
    );
    assert!(
        message.contains("give a config's name, such as `a`"),
        "{message}"
    );
}

#[test]
fn solve_preflop_runs_the_heads_up_game_on_hand_categories() {
    let run = solver(&[
        "solve-preflop",
        "--config",
        "hu",
        "--categories",
        "--iterations",
        "20000",
        "--report-every",
        "10,000",
        "--threads",
        "1",
        "--discount-every",
        "5000",
    ])
    .succeeded();
    assert!(
        value(&run, "Buckets")
            .starts_with("9 on the flop, 9 on the turn and 9 on the river, from hand categories")
    );
    assert!(value(&run, "Game").starts_with("3,691 nodes; 33,705 regrets and 4,563 strategy sums"));
    assert!(value(&run, "Solve").starts_with(
        "20,000 iterations on 1 thread, seed 1; epochs of 5,000 iterations, the first 40 discounted"
    ));
    assert!(run.stdout.contains("\n       10,000  "), "a row at 10,000");
    assert!(value(&run, "Done").starts_with("20,000 iterations in "));
}

#[test]
fn solve_preflop_without_bucket_files_says_how_to_build_them() {
    let empty = scratch("solve-preflop-no-buckets");
    let message = solver(&["solve-preflop", "--config", "hu", "--buckets", arg(&empty)]).failed(1);
    assert!(
        message.contains("build it with `solver build-buckets --street flop --out"),
        "{message}"
    );
}
