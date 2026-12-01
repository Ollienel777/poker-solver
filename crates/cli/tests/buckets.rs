//! Runs `solver build-buckets` as a user would: the options it refuses, a file built once and
//! then found up to date, and the same file again from another number of threads.

use std::path::Path;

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
