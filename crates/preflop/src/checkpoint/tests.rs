use pk_game::GameConfig;

use super::*;
use crate::abstraction::HandCategories;

fn load(name: &str) -> GameConfig {
    let path = format!("{}/../../configs/{name}.toml", env!("CARGO_MANIFEST_DIR"));
    GameConfig::load(&path).unwrap_or_else(|err| panic!("{path} should load: {err}"))
}

fn heads_up() -> Game {
    Game::new(&load("hu"), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap()
}

fn params() -> SolveParams {
    SolveParams {
        seed: 4,
        discount_every: 400,
        discount_epochs: 3,
        strategy_interval: 1,
    }
}

/// A fresh, empty folder under the system's temporary folder.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pk-preflop-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn a_run_killed_and_resumed_is_the_run_straight_through_bit_for_bit() {
    // 2N iterations straight, against N, a checkpoint, a new solver as after a kill, a resume
    // and N more, on one thread, N crossing two of the three discounted epochs' ends.
    let game = heads_up();
    let n = 900;
    let mut straight = Solver::new(&game, &HandCategories, params()).unwrap();
    straight.run(2 * n, 1);

    let dir = scratch("resume");
    {
        let mut first = Solver::new(&game, &HandCategories, params()).unwrap();
        first.run(n, 1);
        save(&first, &dir, Duration::from_secs(3)).unwrap();
    }
    let mut second = Solver::new(&game, &HandCategories, params()).unwrap();
    let resumed = resume(&mut second, &dir).unwrap().unwrap();
    assert_eq!(resumed.iterations, n);
    assert_eq!(resumed.path, dir.join("checkpoint-000000000900.pkc"));
    assert_eq!(resumed.elapsed, Duration::from_secs(3));
    assert!(resumed.skipped.is_empty());
    second.run(n, 1);
    assert_eq!(second.iterations(), 2 * n);
    assert_eq!(straight.regrets(), second.regrets());
    assert_eq!(straight.strategy_sums(), second.strategy_sums());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_last_two_are_kept_and_a_damaged_newest_is_skipped() {
    let game = heads_up();
    let dir = scratch("keep");
    let mut solver = Solver::new(&game, &HandCategories, params()).unwrap();
    // A temporary file from a run killed while writing.
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".checkpoint-000000000050.pkc.tmp"), b"half").unwrap();
    for _ in 0..3 {
        solver.run(100, 1);
        save(&solver, &dir, Duration::from_secs(1)).unwrap();
    }
    let kept: Vec<u64> = list(&dir).unwrap().iter().map(|(i, _)| *i).collect();
    assert_eq!(kept, [300, 200]);
    assert!(!dir.join(".checkpoint-000000000050.pkc.tmp").exists());

    // Cut the newest short: the resume skips it, says why, and loads the one before.
    let newest = dir.join(file_name(300));
    let bytes = fs::read(&newest).unwrap();
    fs::write(&newest, &bytes[..bytes.len() - 10]).unwrap();
    let mut fresh = Solver::new(&game, &HandCategories, params()).unwrap();
    let resumed = resume(&mut fresh, &dir).unwrap().unwrap();
    assert_eq!(resumed.iterations, 200);
    assert_eq!(resumed.skipped.len(), 1);
    assert_eq!(resumed.skipped[0].0, newest);
    assert!(
        resumed.skipped[0].1.contains("cut short"),
        "{}",
        resumed.skipped[0].1
    );

    // A flipped byte in the body is caught by the hash or the frame's checksum.
    let older = dir.join(file_name(200));
    let mut bytes = fs::read(&older).unwrap();
    let last = bytes.len() - 20;
    bytes[last] ^= 0xff;
    fs::write(&older, &bytes).unwrap();
    let mut fresh = Solver::new(&game, &HandCategories, params()).unwrap();
    assert_eq!(resume(&mut fresh, &dir).unwrap(), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_checkpoint_of_another_run_is_refused_and_says_what_differs() {
    let game = heads_up();
    let dir = scratch("mismatch");
    let mut solver = Solver::new(&game, &HandCategories, params()).unwrap();
    solver.run(50, 1);
    save(&solver, &dir, Duration::ZERO).unwrap();

    let other_seed = SolveParams {
        seed: 5,
        ..params()
    };
    let mut other = Solver::new(&game, &HandCategories, other_seed).unwrap();
    let error = resume(&mut other, &dir).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("another set of solve parameters"),
        "{error}"
    );

    // The same tree with a rake: only the config's hash tells them apart.
    let mut raked = load("hu");
    raked.rake.percent = 5.0;
    let raked_game = Game::new(&raked, [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    let mut other = Solver::new(&raked_game, &HandCategories, params()).unwrap();
    let error = resume(&mut other, &dir).unwrap_err();
    assert!(error.to_string().contains("of another config"), "{error}");

    assert_eq!(game_hash(&raked_game), game_hash(&game));
    assert_ne!(config_hash(&raked), config_hash(&load("hu")));
    // An empty or missing folder holds nothing to resume.
    let mut fresh = Solver::new(&game, &HandCategories, params()).unwrap();
    assert_eq!(resume(&mut fresh, &scratch("nothing")).unwrap(), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_header_reads_back() {
    let header = Header {
        config: 1,
        game: 2,
        abstraction: 3,
        params: params(),
        iterations: 123_456_789,
        seconds: 12.5,
        regrets: 33_705,
        strategy: 4_563,
        body_length: 999,
        body_hash: 0xdead_beef,
    };
    assert_eq!(Header::from_bytes(&header.to_bytes()), Some(header));
    let mut bytes = header.to_bytes();
    bytes[8] = 2;
    assert_eq!(Header::from_bytes(&bytes), None, "another format version");
    assert_eq!(Header::from_bytes(&bytes[..100]), None, "a short header");
}
