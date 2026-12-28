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
    assert!(value(&run, "Postflop").starts_with("7 distinct trees, shared by the 7 flops; "));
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
fn estimate_preflop_says_whether_an_8_handed_game_would_be_refused() {
    // Config A fits under the local limit with its postflop trees shared (DECISIONS D28).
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
        "21,538 heads-up, 32,368 3-way, 27,006 4-way, 13,636 5-way, 4,200 6-way, 736 7-way and \
         57 8-way"
    );
    assert!(
        value(&run, "Postflop").starts_with("531 distinct trees, shared by the 99,541 flops; ")
    );
    assert!(
        run.stdout
            .contains("A solve would run: the game needs 4.91 GB, under the limit of 10.00 GB.")
    );
    // Config B does not, and a limit as large as its estimate lets it run.
    let run = solver(&[
        "estimate-preflop",
        "--config",
        "b",
        "--buckets",
        arg(&empty),
    ])
    .succeeded();
    assert!(run.stdout.contains(
        "A solve would be refused: the game needs 17.68 GB, more than the limit of 10.00 GB."
    ));
    let run = solver(&[
        "estimate-preflop",
        "--config",
        "b",
        "--buckets",
        arg(&empty),
        "--max-memory",
        "18",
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
        "--no-checkpoints",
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

/// The iterations of the newest checkpoint in `dir`, or 0.
fn newest_checkpoint(dir: &std::path::Path) -> u64 {
    pk_preflop::checkpoint::list(dir)
        .unwrap()
        .first()
        .map_or(0, |(iterations, _)| *iterations)
}

/// The average strategy at the heads-up root of the solve whose newest checkpoint is in `dir`,
/// or of `solver` itself, weighted by combos: the L1 distance between two such tables.
fn root_distance(a: &pk_preflop::Solver, b: &pk_preflop::Solver) -> f64 {
    use pk_core::{HandClass, NUM_CLASSES};
    let pk_preflop::Node::Decision(root) = a.game().node(pk_preflop::Game::ROOT) else {
        panic!("the root is a decision");
    };
    let k = root.actions as usize;
    let (mut x, mut y) = (vec![0.0; k], vec![0.0; k]);
    let mut distance = 0.0;
    for class in 0..NUM_CLASSES {
        a.average_strategy(&root, class, &mut x);
        b.average_strategy(&root, class, &mut y);
        let combos = HandClass::from_index(class).num_combos() as f64;
        distance += combos * x.iter().zip(&y).map(|(p, q)| (p - q).abs()).sum::<f64>();
    }
    distance / 1326.0
}

#[test]
#[ignore = "slow"]
fn a_multithreaded_solve_killed_without_warning_resumes_from_its_last_checkpoint() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let dir = scratch("killed");
    let mut child = Command::new(env!("CARGO_BIN_EXE_solver"))
        .args([
            "solve-preflop",
            "--config",
            "hu",
            "--categories",
            "--iterations",
            "200000000",
            "--threads",
            "8",
            "--checkpoint-every",
            "2000000",
            "--checkpoint-dir",
            arg(&dir),
        ])
        .current_dir(common::root())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Kill it with no warning once a checkpoint at 6 million or more is written: on Windows
    // TerminateProcess, on Unix SIGKILL. It may be writing the next one at that moment.
    // The strategy file at 4 million is pruned once two later checkpoints are written
    // (DECISIONS P110), so a copy is kept for the comparison below.
    let four = pk_preflop::StrategyFile::file_name(4_000_000);
    let kept_four = scratch("killed-strategy").join(&four);
    let deadline = Instant::now() + Duration::from_secs(600);
    while newest_checkpoint(&dir) < 6_000_000 {
        assert!(
            Instant::now() < deadline,
            "no checkpoint within ten minutes"
        );
        if !kept_four.exists() && dir.join(&four).exists() {
            std::fs::copy(dir.join(&four), &kept_four).unwrap();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !kept_four.exists() {
        std::fs::copy(dir.join(&four), &kept_four).unwrap();
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let killed = newest_checkpoint(&dir);
    println!("killed after the checkpoint at {killed} iterations");

    let total = killed + 4_000_000;
    let run = solver(&[
        "solve-preflop",
        "--config",
        "hu",
        "--categories",
        "--iterations",
        &total.to_string(),
        "--threads",
        "8",
        "--checkpoint-every",
        "2000000",
        "--checkpoint-dir",
        arg(&dir),
        "--resume",
    ])
    .succeeded();
    assert!(
        value(&run, "Resumed").contains(&format!(" at {} iterations", thousands(killed))),
        "{}",
        value(&run, "Resumed")
    );
    assert!(value(&run, "Done").starts_with(&format!("{} iterations in ", thousands(total))));
    assert_eq!(newest_checkpoint(&dir), total);

    // It keeps converging: the strategy moves less between the checkpoints after the resume
    // than between those before the kill (DECISIONS P110).
    let strategy = |iterations: u64| {
        pk_preflop::StrategyFile::load(&dir.join(pk_preflop::StrategyFile::file_name(iterations)))
            .unwrap()
    };
    let before = pk_preflop::distance(
        &strategy(2_000_000),
        &pk_preflop::StrategyFile::load(&kept_four).unwrap(),
    )
    .unwrap()
    .mean;
    let after = pk_preflop::distance(&strategy(total - 2_000_000), &strategy(total))
        .unwrap()
        .mean;
    println!(
        "the strategy moved {before:.4} from 2 to 4 million, {after:.4} in the last 2 million"
    );
    assert!(after < before, "{after} against {before}");

    // The resumed solve's average strategy is the solve's: next to an unbroken run of as many
    // iterations on as many threads, it is no further than two unbroken runs are from each
    // other, which threads make unequal. At 10 million iterations on hand categories the root
    // is far from settled, about 0.3 to 0.4 apart in combo-weighted L1 from run to run.
    let config = pk_game::GameConfig::load(common::root().join("configs/hu.toml")).unwrap();
    let game =
        pk_preflop::Game::new(&config, [9, 9, 9], pk_preflop::Game::DEFAULT_MAX_MEMORY).unwrap();
    let params = pk_preflop::SolveParams::default();
    let abstraction = pk_preflop::HandCategories;
    let mut resumed = pk_preflop::Solver::new(&game, &abstraction, params).unwrap();
    pk_preflop::checkpoint::resume(&mut resumed, &dir)
        .unwrap()
        .unwrap();
    assert_eq!(resumed.iterations(), total);
    let mut unbroken = pk_preflop::Solver::new(&game, &abstraction, params).unwrap();
    unbroken.run(total, 8);
    let mut again = pk_preflop::Solver::new(&game, &abstraction, params).unwrap();
    again.run(total, 8);
    let killed_distance = root_distance(&resumed, &unbroken);
    let thread_distance = root_distance(&again, &unbroken);
    println!(
        "the root's average strategy: {killed_distance:.4} from an unbroken run's, which is \
         {thread_distance:.4} from another's"
    );
    assert!(
        killed_distance < 2.0 * thread_distance + 0.01,
        "{killed_distance} against {thread_distance}"
    );
}

#[test]
fn a_stop_file_stops_the_solve_with_a_checkpoint_that_a_resume_goes_on_from() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let scratch = scratch("stop-file");
    let dir = scratch.join("run");
    let stop = scratch.join("STOP");
    let solve = |iterations: &str, extra: &[&str]| {
        let mut args = vec![
            "solve-preflop",
            "--config",
            "hu",
            "--categories",
            "--iterations",
        ];
        args.push(iterations);
        args.extend(["--threads", "1", "--checkpoint-dir", arg(&dir)]);
        args.extend(extra);
        args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>()
    };
    // A solve of hours, stopped by the file once it runs.
    let mut child = Command::new(env!("CARGO_BIN_EXE_solver"))
        .args(solve("1,000,000,000", &["--stop-file", arg(&stop)]))
        .current_dir(common::root())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    std::fs::write(&stop, "").unwrap();
    let asked = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if asked.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            panic!("the solve did not stop within a minute of the stop file");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    let run = Run {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
    .succeeded();
    println!(
        "stopped {:.2?} after the stop file appeared",
        asked.elapsed()
    );
    let stopped = newest_checkpoint(&dir);
    assert!(stopped > 0 && stopped < 1_000_000_000, "{stopped}");
    assert!(
        value(&run, "Stopped").starts_with(&format!(
            "{} appeared, so the solve stopped at {} of 1,000,000,000 iterations",
            stop.display(),
            thousands(stopped)
        )),
        "{}",
        value(&run, "Stopped")
    );
    assert!(value(&run, "Ran").starts_with(&format!("{} iterations in ", thousands(stopped))));
    assert!(!stop.exists(), "the stop file is removed once answered");
    assert!(
        dir.join(pk_preflop::StrategyFile::file_name(stopped))
            .exists()
    );

    // A stop file there before the solve starts is refused, and the folder is untouched.
    std::fs::write(&stop, "").unwrap();
    let total = stopped + 5_000;
    let args = solve(&total.to_string(), &["--resume", "--stop-file", arg(&stop)]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let message = solver(&args).failed(1);
    assert!(
        message.contains("is there already, so the solve would stop at once"),
        "{message}"
    );
    assert_eq!(newest_checkpoint(&dir), stopped);

    std::fs::remove_file(&stop).unwrap();
    let run = solver(&args).succeeded();
    assert!(
        value(&run, "Resumed").contains(&format!(" at {} iterations", thousands(stopped))),
        "{}",
        value(&run, "Resumed")
    );
    assert!(value(&run, "Done").starts_with(&format!("{} iterations in ", thousands(total))));
    assert_eq!(newest_checkpoint(&dir), total);
}

#[test]
fn looking_for_a_stop_file_that_never_appears_changes_no_bit_of_the_solve() {
    // On one thread, a solve that looks for a stop file every second is cut into one-second
    // pieces, across the epochs' discounts here, and ends with the same regrets and sums.
    let run = |name: &str, extra: &[&str]| {
        let dir = scratch(name);
        let mut args = vec![
            "solve-preflop",
            "--config",
            "hu",
            "--categories",
            "--iterations",
            "300,000",
            "--threads",
            "1",
            "--discount-every",
            "40,000",
            "--checkpoint-dir",
            arg(&dir),
        ];
        args.extend(extra);
        let run = solver(&args).succeeded();
        assert!(value(&run, "Done").starts_with("300,000 iterations in "));
        dir
    };
    let never = scratch("stop-never").join("STOP");
    let polled = run("stop-polled", &["--stop-file", arg(&never)]);
    let plain = run("stop-plain", &[]);
    let config = pk_game::GameConfig::load(common::root().join("configs/hu.toml")).unwrap();
    let game =
        pk_preflop::Game::new(&config, [9, 9, 9], pk_preflop::Game::DEFAULT_MAX_MEMORY).unwrap();
    let params = pk_preflop::SolveParams {
        discount_every: 40_000,
        ..pk_preflop::SolveParams::default()
    };
    let load = |dir: &std::path::Path| {
        let mut solver =
            pk_preflop::Solver::new(&game, &pk_preflop::HandCategories, params).unwrap();
        pk_preflop::checkpoint::resume(&mut solver, dir)
            .unwrap()
            .unwrap();
        assert_eq!(solver.iterations(), 300_000);
        (solver.regrets(), solver.strategy_sums())
    };
    let (polled, plain) = (load(&polled), load(&plain));
    assert!(polled.0 == plain.0, "the regrets differ");
    assert!(
        polled
            .1
            .iter()
            .map(|x| x.to_bits())
            .eq(plain.1.iter().map(|x| x.to_bits())),
        "the strategy sums differ"
    );
}

fn thousands(count: u64) -> String {
    let digits = count.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[test]
fn inspect_and_compare_read_the_strategy_files_a_solve_writes() {
    let dir = scratch("strategy-files");
    solver(&[
        "solve-preflop",
        "--config",
        "hu",
        "--categories",
        "--iterations",
        "40000",
        "--threads",
        "1",
        "--report-every",
        "20000",
        "--checkpoint-every",
        "20000",
        "--checkpoint-dir",
        arg(&dir),
    ])
    .succeeded();
    let first = dir.join("strategy-000000020000.json.zst");
    let last = dir.join("strategy-000000040000.json.zst");
    assert!(first.exists() && last.exists());

    let run = solver(&["inspect-preflop", arg(&last), "--node", "BTN r2.5"]).succeeded();
    assert!(value(&run, "Strategy").starts_with("HU, 40,000 iterations, seed 1, from "));
    assert_eq!(value(&run, "Node"), "`BTN r2.5`: BB to act");
    // The game the file records, shown: inspect-preflop has no config to check it against.
    let recorded = pk_preflop::StrategyFile::load(&last).unwrap().game.unwrap();
    assert_eq!(value(&run, "Game"), recorded.to_string());
    assert!(
        value(&run, "Game").starts_with("config hash ")
            && value(&run, "Game").ends_with(", 9/9/9 buckets"),
        "{}",
        run.stdout
    );
    assert!(value(&run, "Range").starts_with("1326.0 of the 1,326 combos reach it"));
    assert!(value(&run, "Actions").starts_with("f "));
    assert!(
        run.stdout.contains(
            "
r4, to 10bb: "
        ),
        "the 3-bet's grid"
    );
    let run = solver(&[
        "inspect-preflop",
        arg(&last),
        "--node",
        "BTN r2.5",
        "--against",
        "reference/ranges/a/BTN_vs_BB_SRP.toml",
        "--side",
        "oop",
        "--action",
        "c",
    ])
    .succeeded();
    assert!(value(&run, "Against").starts_with("the oop range, BB, of "));
    assert!(
        run.stdout
            .contains("`c` here less the file's range, each class's points")
    );
    let message = solver(&["inspect-preflop", arg(&last), "--node", "BTN r9"]).failed(1);
    assert!(
        message.contains("the actions there are `f`, `c`, `r2.5`"),
        "{message}"
    );

    let run = solver(&["compare-preflop", arg(&first), arg(&last)]).succeeded();
    assert!(value(&run, "Distance").contains("the mean L1 distance over 10 decisions"));
    assert_eq!(value(&run, "Game"), format!("the same: {recorded}"));
    let same = solver(&["compare-preflop", arg(&last), arg(&last)]).succeeded();
    assert!(value(&same, "Distance").starts_with("0.0000,"));

    // What compare-preflop and inspect-preflop do with the game a file records: a file of
    // another config hash under the same name is refused, one of another game hash under the
    // same config hash is compared with a warning, and one that records none (written before
    // files recorded it) is compared and inspected with a note.
    let edited = |name: &str, change: &dyn Fn(&mut pk_preflop::GameIdentity)| {
        let mut strategy = pk_preflop::StrategyFile::load(&first).unwrap();
        let mut game = strategy.game.unwrap();
        change(&mut game);
        strategy.game = Some(game);
        let path = dir.join(name);
        strategy.save(&path).unwrap();
        path
    };
    let other_config = edited("other-config.json.zst", &|game| game.config_hash ^= 1);
    let message = solver(&["compare-preflop", arg(&other_config), arg(&last)]).failed(1);
    assert!(
        message.contains("the two strategies are of different games: both are of config HU, but one's config hash is "),
        "{message}"
    );
    let other_game = edited("other-game.json.zst", &|game| game.buckets = [8, 8, 8]);
    let run_other = solver(&["compare-preflop", arg(&other_game), arg(&last)]).succeeded();
    assert!(
        value(&run_other, "Game").starts_with(
            "warning: one config, but the solves' games differ, so the distance is between \
             different abstractions: A has config hash "
        ),
        "{}",
        run_other.stdout
    );
    assert_eq!(value(&run_other, "Distance"), value(&run, "Distance"));
    let mut old = pk_preflop::StrategyFile::load(&first).unwrap();
    old.game = None;
    let old_path = dir.join("old.json.zst");
    old.save(&old_path).unwrap();
    let run_old = solver(&["compare-preflop", arg(&old_path), arg(&last)]).succeeded();
    assert_eq!(
        value(&run_old, "Game"),
        "warning: A records no game hash, so the files are matched by their config name and \
         preflop tree alone"
    );
    assert_eq!(value(&run_old, "Distance"), value(&run, "Distance"));
    let inspect_old = solver(&["inspect-preflop", arg(&old_path)]).succeeded();
    assert_eq!(
        value(&inspect_old, "Game"),
        "not recorded: the file was written before strategy files recorded their game"
    );

    // A plain JSON file, as solves wrote them before they were compressed, reads the same: the
    // same distance, and the same comparison with a range file.
    let plain = dir.join("strategy-000000020000.json");
    let strategy = pk_preflop::StrategyFile::load(&first).unwrap();
    std::fs::write(&plain, serde_json::to_string(&strategy).unwrap()).unwrap();
    let from_plain = solver(&["compare-preflop", arg(&plain), arg(&last)]).succeeded();
    assert_eq!(value(&from_plain, "Distance"), value(&run, "Distance"));
    let against = |file: &std::path::Path| {
        let run = solver(&[
            "inspect-preflop",
            arg(file),
            "--node",
            "BTN r2.5",
            "--against",
            "reference/ranges/a/BTN_vs_BB_SRP.toml",
            "--side",
            "oop",
            "--action",
            "c",
        ])
        .succeeded();
        run.stdout
            .split_once("Strategy")
            .unwrap()
            .1
            .lines()
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(against(&plain), against(&first));
}

#[test]
fn a_slow_run_writes_its_timed_checkpoints_on_time() {
    // No row and no counted checkpoint falls inside the run, so every checkpoint before the
    // last is the timer's: one every 0.3 s of a run of a few seconds.
    let dir = scratch("timed-checkpoints");
    let run = solver(&[
        "solve-preflop",
        "--config",
        "hu",
        "--categories",
        "--iterations",
        "200000",
        "--threads",
        "1",
        "--report-every",
        "1000000000",
        "--checkpoint-minutes",
        "0.005",
        "--checkpoint-dir",
        arg(&dir),
    ])
    .succeeded();
    let written = run.stdout.matches("  checkpoint ").count();
    assert!(written >= 3, "{written} checkpoints");
    // Each timed checkpoint stands at the iteration the timer stopped the solver at, and each
    // wrote its strategy file; those kept are the ones beside the last two checkpoints and the
    // first of each decade of iterations (DECISIONS P110).
    let iterations: Vec<u64> = run
        .stdout
        .lines()
        .filter_map(|line| line.split_once("checkpoint-")?.1.split_once(".pkc"))
        .map(|(digits, _)| digits.parse().unwrap())
        .collect();
    assert_eq!(iterations.len(), written);
    let kept = pk_preflop::export::kept(&iterations, &iterations[iterations.len() - 2..]);
    let mut strategies: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("strategy-"))
        .collect();
    strategies.sort();
    let expected: Vec<String> = kept
        .iter()
        .map(|&i| pk_preflop::StrategyFile::file_name(i))
        .collect();
    assert_eq!(strategies, expected);
}

#[test]
fn export_ranges_writes_a_checked_range_file_for_every_heads_up_line_a_solve_reaches() {
    let dir = scratch("export-ranges");
    let checkpoints = dir.join("run");
    solver(&[
        "solve-preflop",
        "--config",
        "hu",
        "--categories",
        "--iterations",
        "20000",
        "--threads",
        "1",
        "--report-every",
        "10000",
        "--checkpoint-every",
        "10000",
        "--checkpoint-dir",
        arg(&checkpoints),
    ])
    .succeeded();
    let newest = checkpoints.join("strategy-000000020000.json.zst");
    let config = pk_game::GameConfig::load(common::root().join("configs/hu.toml")).unwrap();

    // Every formation, from the newest strategy file in the folder.
    let out = dir.join("ranges");
    let run = solver(&[
        "export-ranges",
        "--config",
        "hu",
        "--all",
        "--checkpoint-dir",
        arg(&checkpoints),
        "--out",
        arg(&out),
    ])
    .succeeded();
    assert!(value(&run, "Strategy").starts_with("20,000 iterations, seed 1, from "));
    assert!(value(&run, "Strategy").ends_with("strategy-000000020000.json.zst"));
    assert!(value(&run, "Out").starts_with("7 range files in "));
    // The file records its game, and its config hash is the config's.
    let recorded = pk_preflop::StrategyFile::load(&newest)
        .unwrap()
        .game
        .unwrap();
    assert_eq!(
        recorded.config_hash,
        pk_preflop::checkpoint::config_hash(&config)
    );
    assert_eq!(
        value(&run, "Game"),
        format!(
            "checked: the strategy file records config hash {:016x}, config HU's",
            recorded.config_hash
        )
    );
    let files = out.join("hu");
    let mut names: Vec<String> = std::fs::read_dir(&files)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "BB_vs_BTN_3BP.toml",
            "BB_vs_BTN_4BP.toml",
            "BB_vs_BTN_LP.toml",
            "BB_vs_BTN_SRP.toml",
            "BTN_vs_BB_3BP.toml",
            "BTN_vs_BB_4BP.toml",
            "BTN_vs_BB_SRP.toml",
        ]
    );
    let srp = pk_game::RangeFile::load(files.join("BTN_vs_BB_SRP.toml")).unwrap();
    srp.check(&config).unwrap();
    assert_eq!(
        (
            srp.config.as_str(),
            srp.formation.as_str(),
            srp.line.as_str()
        ),
        ("hu", "BTN_vs_BB_SRP", "BTN r2.5, BB c")
    );
    assert_eq!((srp.pot, srp.effective_stack), (500, 9750));
    assert_eq!(
        srp.source,
        "exported from strategy-000000020000.json.zst, 20000 iterations, seed 1"
    );
    // The BB's weight of a class is its probability of calling the open, as the file holds it.
    let strategy = pk_preflop::StrategyFile::load(&newest).unwrap();
    let open = strategy.node("BTN r2.5").unwrap();
    let root = strategy.node("").unwrap();
    let call = open.actions.iter().position(|a| a.token == "c").unwrap();
    let raise = root.actions.iter().position(|a| a.token == "r2.5").unwrap();
    for class in pk_core::HandClass::all() {
        let combo = class.combos().next().unwrap();
        let bb_weight = open.strategy[class.index()][call] as f32;
        let btn_weight = root.strategy[class.index()][raise] as f32;
        assert_eq!(srp.oop.range.weight(combo).to_bits(), bb_weight.to_bits());
        assert_eq!(srp.ip.range.weight(combo).to_bits(), btn_weight.to_bits());
    }
    for name in &names {
        pk_game::RangeFile::load(files.join(name))
            .unwrap()
            .check(&config)
            .unwrap();
    }

    // One formation, from a named file, and in any case: the same file.
    let single = dir.join("single");
    let single_run = solver(&[
        "export-ranges",
        "--config",
        "hu",
        "--formation",
        "btn_vs_bb_srp",
        "--strategy",
        arg(&newest),
        "--out",
        arg(&single),
    ])
    .succeeded();
    // A bare strategy file is checked by the game it records, as from the folder.
    assert_eq!(value(&single_run, "Game"), value(&run, "Game"));
    assert_eq!(
        std::fs::read_to_string(single.join("hu/BTN_vs_BB_SRP.toml")).unwrap(),
        std::fs::read_to_string(files.join("BTN_vs_BB_SRP.toml")).unwrap()
    );
    assert_eq!(std::fs::read_dir(single.join("hu")).unwrap().count(), 1);

    // The listing needs no strategy.
    let list = solver(&["export-ranges", "--config", "hu", "--list"]).succeeded();
    assert_eq!(value(&list, "Formations"), "7 lines reach a heads-up flop");
    list.prints(&["BTN_vs_BB_SRP: 5bb pot, 97.5bb behind, `BTN r2.5, BB c`"]);

    // What is refused.
    let message = solver(&[
        "export-ranges",
        "--config",
        "hu",
        "--formation",
        "CO_vs_BB_SRP",
        "--strategy",
        arg(&newest),
    ])
    .failed(1);
    assert!(
        message.contains("config HU has no formation `CO_vs_BB_SRP`; `solver export-ranges --config hu --list` lists its 7 formations"),
        "{message}"
    );
    let message = solver(&["export-ranges", "--config", "hu", "--all"]).failed(1);
    assert!(message.contains("give the strategy"), "{message}");
    let message = solver(&[
        "export-ranges",
        "--config",
        "hu",
        "--all",
        "--strategy",
        arg(&newest),
        "--out",
        "reference/ranges",
    ])
    .failed(1);
    assert!(message.contains("is inside reference/"), "{message}");
    // From a subfolder too, by a path that goes up and back down: nothing is written.
    let message = common::solver_in(
        &common::root().join("crates"),
        &[
            "export-ranges",
            "--config",
            "../configs/hu.toml",
            "--all",
            "--strategy",
            arg(&newest),
            "--out",
            "../reference/zz-export-ranges",
        ],
    )
    .failed(1);
    assert!(message.contains("is inside reference/"), "{message}");
    assert!(!common::root().join("reference/zz-export-ranges").exists());
    // A line the strategy never reaches, asked for by name: here the BTN never opens.
    let mut never = strategy.clone();
    let root_node = never.nodes.iter_mut().find(|n| n.path.is_empty()).unwrap();
    let fold = root_node
        .actions
        .iter()
        .position(|a| a.token == "f")
        .unwrap();
    for row in &mut root_node.strategy {
        for (k, p) in row.iter_mut().enumerate() {
            *p = if k == fold { 1.0 } else { 0.0 };
        }
    }
    let never_path = dir.join("never.json.zst");
    never.save(&never_path).unwrap();
    let message = solver(&[
        "export-ranges",
        "--config",
        "hu",
        "--formation",
        "BTN_vs_BB_SRP",
        "--strategy",
        arg(&never_path),
        "--out",
        arg(&dir.join("never")),
    ])
    .failed(1);
    assert!(
        message.contains("the strategy never reaches `BTN_vs_BB_SRP` (BTN r2.5, BB c)"),
        "{message}"
    );
    // A strategy of another config.
    let message = solver(&[
        "export-ranges",
        "--config",
        "a",
        "--all",
        "--strategy",
        arg(&newest),
        "--out",
        arg(&dir.join("a")),
    ])
    .failed(1);
    assert!(
        message.contains("the strategy file is not of this config's preflop tree"),
        "{message}"
    );
    // A file as solves wrote them before strategy files recorded their game: no `game`. In a
    // folder of its own with the checkpoint beside it, and in one without.
    let mut old = strategy.clone();
    old.game = None;
    let old_dir = dir.join("old");
    std::fs::create_dir_all(&old_dir).unwrap();
    let old_file = old_dir.join("strategy-000000020000.json.zst");
    old.save(&old_file).unwrap();
    std::fs::copy(
        checkpoints.join("checkpoint-000000020000.pkc"),
        old_dir.join("checkpoint-000000020000.pkc"),
    )
    .unwrap();
    let lone = dir.join("lone");
    std::fs::create_dir_all(&lone).unwrap();
    std::fs::copy(&old_file, lone.join("strategy-000000020000.json.zst")).unwrap();

    // The same preflop tree under another rake or abstract postflop sizing: refused by the game
    // the strategy file records, from a bare `--strategy` and from `--checkpoint-dir`; and for a
    // file that records none, by the checkpoint beside it.
    let hu = std::fs::read_to_string(common::root().join("configs/hu.toml")).unwrap();
    for (name, from, to) in [
        (
            "raked",
            "percent = 0.0\ncap_bb = 0.0",
            "percent = 5.0\ncap_bb = 3.0",
        ),
        (
            "sized",
            "[abstract_postflop]     # the small tree inside the preflop solve, on a street two \
             players start\nbets = [0.75]",
            "[abstract_postflop]\nbets = [0.5]",
        ),
    ] {
        assert!(hu.contains(from), "{from}");
        let other = dir.join(format!("{name}.toml"));
        std::fs::write(&other, hu.replacen(from, to, 1)).unwrap();
        let other_config = pk_game::GameConfig::load(&other).unwrap();
        let other_hash = pk_preflop::checkpoint::config_hash(&other_config);
        assert_ne!(other_hash, recorded.config_hash, "{name}");
        let refused = format!(
            "the strategy file is of another game than config HU: it records config hash {:016x} \
             and config HU's is {other_hash:016x}",
            recorded.config_hash
        );
        let out = dir.join(name);
        for source in [
            ["--strategy", arg(&newest)],
            ["--checkpoint-dir", arg(&checkpoints)],
        ] {
            let message = solver(&[
                "export-ranges",
                "--config",
                arg(&other),
                "--all",
                source[0],
                source[1],
                "--out",
                arg(&out),
            ])
            .failed(1);
            assert!(
                message.contains(&refused),
                "{name} {}: {message}",
                source[0]
            );
        }
        let message = solver(&[
            "export-ranges",
            "--config",
            arg(&other),
            "--all",
            "--checkpoint-dir",
            arg(&old_dir),
            "--out",
            arg(&out),
        ])
        .failed(1);
        assert!(
            message.contains("checkpoint-000000020000.pkc is a checkpoint of another game than config HU: its header's config hash is "),
            "{message}"
        );
        // A file that records no game, bare or alone in its folder: exported, with the warning.
        for source in [
            ["--strategy", arg(&old_file)],
            ["--checkpoint-dir", arg(&lone)],
        ] {
            let run = solver(&[
                "export-ranges",
                "--config",
                arg(&other),
                "--all",
                source[0],
                source[1],
                "--out",
                arg(&dir.join(format!("{name}-old"))),
            ])
            .succeeded();
            assert!(
                value(&run, "Game").starts_with("warning: the strategy file records no game hash"),
                "{name} {}: {}",
                source[0],
                run.stdout
            );
        }
        assert!(!out.exists(), "{name}: nothing is written");
    }
    // A file that records no game loads and exports as before: checked by the checkpoint beside
    // it, and with the warning when it is bare or the checkpoint is not there.
    let run = solver(&[
        "export-ranges",
        "--config",
        "hu",
        "--all",
        "--checkpoint-dir",
        arg(&old_dir),
        "--out",
        arg(&dir.join("old-out")),
    ])
    .succeeded();
    assert!(
        value(&run, "Game").starts_with(
            "checked: the strategy file records no game hash, and the config hash of "
        ),
        "{}",
        run.stdout
    );
    assert!(
        value(&run, "Game").ends_with("checkpoint-000000020000.pkc is config HU's"),
        "{}",
        run.stdout
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("old-out/hu/BTN_vs_BB_SRP.toml")).unwrap(),
        std::fs::read_to_string(files.join("BTN_vs_BB_SRP.toml")).unwrap()
    );
    let run = solver(&[
        "export-ranges",
        "--config",
        "hu",
        "--formation",
        "BTN_vs_BB_SRP",
        "--strategy",
        arg(&old_file),
        "--out",
        arg(&dir.join("old-bare")),
    ])
    .succeeded();
    assert!(
        value(&run, "Game").starts_with(
            "warning: the strategy file records no game hash, as files written before they \
             recorded one do not, so its game cannot be checked beyond its preflop tree and \
             raise amounts"
        ),
        "{}",
        run.stdout
    );
    let run = solver(&[
        "export-ranges",
        "--config",
        "hu",
        "--all",
        "--checkpoint-dir",
        arg(&lone),
        "--out",
        arg(&dir.join("lone-out")),
    ])
    .succeeded();
    assert!(
        value(&run, "Game").contains(
            "checkpoint-000000020000.pkc is not there, so the strategy's game cannot be checked \
             beyond its preflop tree and raise amounts"
        ),
        "{}",
        run.stdout
    );
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let message = solver(&[
        "export-ranges",
        "--config",
        "hu",
        "--all",
        "--checkpoint-dir",
        arg(&empty),
    ])
    .failed(1);
    assert!(message.contains("holds no strategy file"), "{message}");
    let _ = std::fs::remove_dir_all(&dir);
}
