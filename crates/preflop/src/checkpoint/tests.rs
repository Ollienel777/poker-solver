use pk_game::GameConfig;

use super::*;
use crate::abstraction::{CardAbstraction, HandCategories};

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

#[test]
fn a_checkpoint_written_whole_at_once_loads_as_a_streamed_one_does() {
    // The format before streaming: the body made whole in memory and compressed in one call.
    // Such a file reads back into the same state, so checkpoints written before still load.
    let game = heads_up();
    let mut solver = Solver::new(&game, &HandCategories, params()).unwrap();
    solver.run(700, 1);
    let mut raw = Vec::new();
    for regret in solver.regrets() {
        raw.extend_from_slice(&regret.to_le_bytes());
    }
    for sum in solver.strategy_sums() {
        raw.extend_from_slice(&sum.to_le_bytes());
    }
    let compressed = zstd::encode_all(&raw[..], LEVEL).unwrap();
    let header = Header {
        config: config_hash(game.config()),
        game: game_hash(&game),
        abstraction: HandCategories.fingerprint(),
        params: params(),
        iterations: 700,
        seconds: 2.0,
        regrets: game.regrets_len(),
        strategy: game.strategy_len(),
        body_length: compressed.len() as u64,
        body_hash: fnv1a(FNV_OFFSET, &raw),
    };
    let dir = scratch("whole-at-once");
    fs::create_dir_all(&dir).unwrap();
    let mut bytes = header.to_bytes().to_vec();
    bytes.extend_from_slice(&compressed);
    fs::write(dir.join(file_name(700)), &bytes).unwrap();
    let mut fresh = Solver::new(&game, &HandCategories, params()).unwrap();
    assert_eq!(resume(&mut fresh, &dir).unwrap().unwrap().iterations, 700);
    assert_eq!(fresh.regrets(), solver.regrets());
    assert_eq!(fresh.strategy_sums(), solver.strategy_sums());

    // And a streamed file holds the same body and hash in its header.
    let streamed = save(&solver, &scratch("streamed"), Duration::from_secs(2)).unwrap();
    let file = fs::read(&streamed).unwrap();
    let read = Header::from_bytes(&file).unwrap();
    assert_eq!(read.body_hash, header.body_hash);
    assert_eq!(read.body_length as usize, file.len() - HEADER_BYTES);
    assert_eq!(zstd::decode_all(&file[HEADER_BYTES..]).unwrap(), raw);
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(streamed.parent().unwrap());
}

#[test]
fn a_checkpoint_of_the_game_before_trees_were_shared_is_refused_as_another_game() {
    // The heads-up game's hash at adf81ab, the commit before postflop trees were shared, when
    // its flops were chance nodes and its postflop ends were in seats. Its rows are where they
    // were, but the hash covers the layout, so its checkpoints are refused.
    const BEFORE: u64 = 0x2e52_e09a_a4f7_f423;
    let game = heads_up();
    assert_ne!(game_hash(&game), BEFORE);
    let mut solver = Solver::new(&game, &HandCategories, params()).unwrap();
    solver.run(100, 1);
    let mut raw = Vec::new();
    for regret in solver.regrets() {
        raw.extend_from_slice(&regret.to_le_bytes());
    }
    for sum in solver.strategy_sums() {
        raw.extend_from_slice(&sum.to_le_bytes());
    }
    let compressed = zstd::encode_all(&raw[..], LEVEL).unwrap();
    let header = Header {
        config: config_hash(game.config()),
        game: BEFORE,
        abstraction: HandCategories.fingerprint(),
        params: params(),
        iterations: 100,
        seconds: 1.0,
        regrets: game.regrets_len(),
        strategy: game.strategy_len(),
        body_length: compressed.len() as u64,
        body_hash: fnv1a(FNV_OFFSET, &raw),
    };
    let dir = scratch("before-sharing");
    fs::create_dir_all(&dir).unwrap();
    let mut bytes = header.to_bytes().to_vec();
    bytes.extend_from_slice(&compressed);
    fs::write(dir.join(file_name(100)), &bytes).unwrap();
    let mut fresh = Solver::new(&game, &HandCategories, params()).unwrap();
    let error = resume(&mut fresh, &dir).unwrap_err();
    assert!(error.to_string().contains("of another game"), "{error}");
    assert_eq!(fresh.iterations(), 0);
    // The same file with this game's hash loads.
    let header = Header {
        game: game_hash(&game),
        ..header
    };
    let mut bytes = header.to_bytes().to_vec();
    bytes.extend_from_slice(&compressed);
    fs::write(dir.join(file_name(100)), &bytes).unwrap();
    assert_eq!(resume(&mut fresh, &dir).unwrap().unwrap().iterations, 100);
    assert_eq!(fresh.regrets(), solver.regrets());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_damaged_body_leaves_the_solver_as_new() {
    let game = heads_up();
    let dir = scratch("cleared");
    let mut solver = Solver::new(&game, &HandCategories, params()).unwrap();
    solver.run(300, 1);
    let path = save(&solver, &dir, Duration::ZERO).unwrap();
    // Damage the end of the body: the regrets read before it are loaded, then thrown away.
    let mut bytes = fs::read(&path).unwrap();
    let at = bytes.len() - 12;
    bytes[at] ^= 0x55;
    fs::write(&path, &bytes).unwrap();
    let mut fresh = Solver::new(&game, &HandCategories, params()).unwrap();
    assert_eq!(resume(&mut fresh, &dir).unwrap(), None);
    assert_eq!(fresh.iterations(), 0);
    assert!(fresh.regrets().iter().all(|&r| r == 0));
    assert!(fresh.strategy_sums().iter().all(|&s| s == 0.0));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_checkpoint_beside_a_strategy_refuses_another_rake_or_abstraction() {
    // The checks `solver export-ranges --checkpoint-dir` makes (DECISIONS P113): a config of
    // the same preflop tree, but another rake or abstract postflop sizing, is refused, naming
    // both hashes; the config itself is checked; a folder without the checkpoint says so.
    let game = heads_up();
    let dir = scratch("beside");
    let mut solver = Solver::new(&game, &HandCategories, params()).unwrap();
    solver.run(50, 1);
    let path = save(&solver, &dir, Duration::ZERO).unwrap();
    let hu = load("hu");
    assert_eq!(
        check_beside(&hu, &dir, 50).unwrap(),
        Beside::Checked(path.clone())
    );
    assert_eq!(read_header(&path).unwrap().config, config_hash(&hu));

    let mut raked = hu.clone();
    raked.rake.percent = 5.0;
    raked.rake.cap = 300;
    let mut sized = hu.clone();
    sized.abstract_postflop.bets = vec![0.5];
    for other in [&raked, &sized] {
        let error = check_beside(other, &dir, 50).unwrap_err().to_string();
        assert!(
            error.contains("is a checkpoint of another game than config HU"),
            "{error}"
        );
        assert!(
            error.contains(&format!("{:016x}", config_hash(&hu))),
            "{error}"
        );
        assert!(
            error.contains(&format!("{:016x}", config_hash(other))),
            "{error}"
        );
    }

    assert_eq!(
        check_beside(&hu, &dir, 49).unwrap(),
        Beside::Missing(dir.join(file_name(49)))
    );
    fs::write(dir.join(file_name(7)), b"not a checkpoint").unwrap();
    let error = check_beside(&hu, &dir, 7).unwrap_err().to_string();
    assert!(error.contains("does not read as a checkpoint"), "{error}");
    let _ = fs::remove_dir_all(&dir);
}
