use std::collections::HashMap;

use pk_game::GameConfig;

use super::*;
use crate::abstraction::{CardAbstraction, HandCategories};
use crate::game::Game;
use crate::solve::SolveParams;

fn heads_up() -> Game {
    let path = format!("{}/../../configs/hu.toml", env!("CARGO_MANIFEST_DIR"));
    Game::new(
        &GameConfig::load(path).unwrap(),
        [9, 9, 9],
        Game::DEFAULT_MAX_MEMORY,
    )
    .unwrap()
}

#[test]
fn the_strategy_file_holds_every_preflop_decision_and_reads_back() {
    let game = heads_up();
    let mut solver = Solver::new(&game, &HandCategories, SolveParams::default()).unwrap();
    solver.run(5_000, 1);
    let file = StrategyFile::of(&solver);
    assert_eq!(
        (file.config.as_str(), file.iterations, file.seed),
        ("HU", 5_000, 1)
    );
    assert_eq!(file.nodes.len(), 10);
    let root = &file.nodes[0];
    assert_eq!((root.path.as_str(), root.actor.as_str()), ("", "BTN"));
    let tokens: Vec<&str> = root.actions.iter().map(|a| a.token.as_str()).collect();
    assert_eq!(tokens, ["f", "c", "r2.5"]);
    assert_eq!(root.actions[2].to, Some(250));
    let open = file.node("BTN r2.5").unwrap();
    assert_eq!(open.actor, "BB");
    for node in &file.nodes {
        assert_eq!(node.strategy.len(), NUM_CLASSES);
        for row in &node.strategy {
            assert_eq!(row.len(), node.actions.len());
            assert!((row.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        }
    }
    let dir = scratch("reads-back");
    let path = dir.join("saved.json.zst");
    file.save(&path).unwrap();
    assert_eq!(StrategyFile::load(&path).unwrap(), file);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An empty folder of its own under the system's temporary folder.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pk-preflop-export-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Config A at a 4-handed table, on hand categories: a multiway preflop tree, many lines deep.
fn four_handed() -> Game {
    Game::new(
        &crate::game::tests::four_handed(),
        [9, 9, 9],
        Game::DEFAULT_MAX_MEMORY,
    )
    .unwrap()
}

/// Every number of a strategy file, as bits, so that two files compare to the bit.
fn bits(file: &StrategyFile) -> Vec<u64> {
    file.nodes
        .iter()
        .flat_map(|node| node.strategy.iter().flatten().map(|p| p.to_bits()))
        .collect()
}

fn decompress(path: &std::path::Path) -> Vec<u8> {
    zstd::decode_all(std::fs::File::open(path).unwrap()).unwrap()
}

#[test]
fn a_file_written_from_the_solver_is_the_strategy_files_json_compressed_and_reads_back_to_the_bit()
{
    for game in [heads_up(), four_handed()] {
        let mut solver = Solver::new(&game, &HandCategories, SolveParams::default()).unwrap();
        solver.run(3_000, 1);
        let dir = scratch(&format!("written-{}", game.seats()));
        let path = StrategyFile::write(&solver, &dir).unwrap();
        assert_eq!(path, dir.join("strategy-000000003000.json.zst"));
        assert_eq!(
            StrategyFile::file_name(3_000),
            "strategy-000000003000.json.zst"
        );
        let file = StrategyFile::of(&solver);
        // The same document as before the change, byte for byte, in one zstd frame.
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes[..4], [0x28, 0xB5, 0x2F, 0xFD]);
        assert_eq!(decompress(&path), serde_json::to_vec(&file).unwrap());
        let loaded = StrategyFile::load(&path).unwrap();
        assert_eq!(loaded, file);
        assert_eq!(bits(&loaded), bits(&file));
        // No temporary file is left, and saving the loaded file writes the same bytes.
        let again = dir.join("again.json.zst");
        loaded.save(&again).unwrap();
        assert_eq!(decompress(&again), decompress(&path));
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|name| !name.ends_with(".tmp")),
            "{names:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_plain_json_file_as_solves_wrote_before_still_loads_to_the_bit() {
    let game = four_handed();
    let mut solver = Solver::new(&game, &HandCategories, SolveParams::default()).unwrap();
    solver.run(2_000, 1);
    let file = StrategyFile::of(&solver);
    let dir = scratch("plain");
    // As `save` wrote it before: the whole text, uncompressed.
    let plain = dir.join(StrategyFile::plain_file_name(2_000));
    assert!(plain.ends_with("strategy-000000002000.json"));
    std::fs::write(&plain, serde_json::to_string(&file).unwrap()).unwrap();
    let loaded = StrategyFile::load(&plain).unwrap();
    assert_eq!(bits(&loaded), bits(&file));
    assert_eq!(loaded, file);
    // The compressed file is found first; the plain one when it is the only one.
    assert_eq!(StrategyFile::find_in(&dir, 2_000), Some(plain.clone()));
    let path = StrategyFile::write(&solver, &dir).unwrap();
    assert_eq!(StrategyFile::find_in(&dir, 2_000), Some(path));
    assert_eq!(StrategyFile::find_in(&dir, 1_000), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_of_another_format_or_damaged_is_refused() {
    let game = heads_up();
    let mut solver = Solver::new(&game, &HandCategories, SolveParams::default()).unwrap();
    solver.run(1_000, 1);
    let dir = scratch("refused");
    let mut file = StrategyFile::of(&solver);
    file.format = 2;
    let other = dir.join("other.json.zst");
    file.save(&other).unwrap();
    assert!(matches!(
        StrategyFile::load(&other),
        Err(StrategyError::Format { found: 2, .. })
    ));
    assert!(matches!(
        change_since(&other, &solver),
        Err(StrategyError::Format { found: 2, .. })
    ));
    // A compressed file cut short fails as a bad file, not as a strategy.
    let path = StrategyFile::write(&solver, &dir).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let cut = dir.join("cut.json.zst");
    std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
    assert!(matches!(
        StrategyFile::load(&cut),
        Err(StrategyError::Json { .. })
    ));
    assert!(change_since(&cut, &solver).is_err());
    // A strategy of another game is not compared with the solver's.
    let four = four_handed();
    let other_solver = Solver::new(&four, &HandCategories, SolveParams::default()).unwrap();
    let error = change_since(&path, &other_solver).unwrap_err();
    assert!(matches!(error, StrategyError::Different { .. }), "{error}");
    // A file of the same config with a decision fewer or a decision more than the solve's: the
    // first matches the solve as far as it goes, and must still be refused, not measured over
    // the decisions it has.
    let whole = StrategyFile::of(&solver);
    let mut fewer = whole.clone();
    fewer.nodes.pop();
    let mut more = whole.clone();
    more.nodes.push(whole.nodes.last().unwrap().clone());
    for (name, file) in [("fewer", fewer), ("more", more)] {
        let path = dir.join(format!("{name}.json.zst"));
        file.save(&path).unwrap();
        let error = change_since(&path, &solver).unwrap_err();
        assert!(
            matches!(error, StrategyError::Different { .. }),
            "{name}: {error}"
        );
    }
    assert!(change_since(&path, &solver).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The distance as it was computed before it streamed (DECISIONS P110, at 977300a): a walk of
/// the whole tree from the root, kept here as the oracle the streamed distance must match to
/// the bit.
fn distance_before(a: &StrategyFile, b: &StrategyFile) -> (f64, Vec<(String, f64, f64)>) {
    let index: HashMap<&str, usize> = a
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.path.as_str(), i))
        .collect();
    let combos: Vec<f64> = (0..NUM_CLASSES)
        .map(|class| HandClass::from_index(class).num_combos() as f64)
        .collect();
    let mut nodes = vec![(String::new(), 0.0, 0.0); a.nodes.len()];
    let mut stack: Vec<(usize, f64, HashMap<String, Vec<f64>>)> = vec![(0, 1.0, HashMap::new())];
    while let Some((at, reach, ranges)) = stack.pop() {
        let (x, y) = (&a.nodes[at], &b.nodes[at]);
        let range = ranges
            .get(&x.actor)
            .cloned()
            .unwrap_or_else(|| combos.clone());
        let mass: f64 = range.iter().sum();
        let mut node_distance = 0.0;
        if mass > 0.0 {
            for class in 0..NUM_CLASSES {
                let l1: f64 = x.strategy[class]
                    .iter()
                    .zip(&y.strategy[class])
                    .map(|(p, q)| (p - q).abs())
                    .sum();
                node_distance += range[class] * l1;
            }
            node_distance /= mass;
        }
        nodes[at] = (x.path.clone(), reach, node_distance);
        for (k, action) in x.actions.iter().enumerate() {
            let item = format!("{} {}", x.actor, action.token);
            let child = if x.path.is_empty() {
                item
            } else {
                format!("{}, {item}", x.path)
            };
            let Some(&child) = index.get(child.as_str()) else {
                continue;
            };
            let mean = |class: usize| (x.strategy[class][k] + y.strategy[class][k]) / 2.0;
            let next: Vec<f64> = (0..NUM_CLASSES).map(|c| range[c] * mean(c)).collect();
            let taken: f64 = next.iter().sum();
            let child_reach = if mass > 0.0 {
                reach * taken / mass
            } else {
                0.0
            };
            let mut ranges = ranges.clone();
            ranges.insert(x.actor.clone(), next);
            stack.push((child, child_reach, ranges));
        }
    }
    let total: f64 = nodes.iter().map(|n| n.1).sum();
    let mean = if total > 0.0 {
        nodes.iter().map(|n| n.1 * n.2).sum::<f64>() / total
    } else {
        0.0
    };
    (mean, nodes)
}

#[test]
fn the_distance_is_the_same_to_the_bit_from_plain_or_compressed_files_or_a_live_solver() {
    for game in [heads_up(), four_handed()] {
        let dir = scratch(&format!("distance-{}", game.seats()));
        let mut solver = Solver::new(&game, &HandCategories, SolveParams::default()).unwrap();
        solver.run(2_000, 1);
        let early = StrategyFile::of(&solver);
        let early_path = StrategyFile::write(&solver, &dir).unwrap();
        let early_plain = dir.join(StrategyFile::plain_file_name(2_000));
        std::fs::write(&early_plain, serde_json::to_string(&early).unwrap()).unwrap();
        solver.run(6_000, 1);
        let late = StrategyFile::of(&solver);

        let (mean, nodes) = distance_before(&early, &late);
        assert!(mean > 0.0);
        let d = distance(&early, &late).unwrap();
        assert_eq!(d.mean.to_bits(), mean.to_bits());
        assert_eq!(d.nodes.len(), nodes.len());
        for (streamed, walked) in d.nodes.iter().zip(&nodes) {
            assert_eq!(streamed.0, walked.0);
            assert_eq!(streamed.1.to_bits(), walked.1.to_bits(), "{}", walked.0);
            assert_eq!(streamed.2.to_bits(), walked.2.to_bits(), "{}", walked.0);
        }
        // Read from either form of the early file, or streamed against the live solver.
        for path in [&early_path, &early_plain] {
            let read = StrategyFile::load(path).unwrap();
            assert_eq!(
                distance(&read, &late).unwrap().mean.to_bits(),
                mean.to_bits()
            );
            let change = change_since(path, &solver).unwrap();
            assert_eq!(change.iterations, 2_000);
            assert_eq!(change.mean.to_bits(), mean.to_bits());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_files_kept_are_those_beside_kept_checkpoints_and_the_first_of_each_decade() {
    // Timed checkpoints rarely stand on a power of ten: the first file in each decade stands for
    // it. A file at 0 iterations is a decade of its own.
    let strategies = [
        0, 7, 12, 40, 1_000, 3_500, 9_999, 17_000, 2_000_000, 4_000_000, 6_000_000,
    ];
    let keep = kept(&strategies, &[4_000_000, 6_000_000]);
    let keep: Vec<u64> = keep.into_iter().collect();
    assert_eq!(
        keep,
        [0, 7, 12, 1_000, 17_000, 2_000_000, 4_000_000, 6_000_000]
    );
    // A file at a power of ten is always the first of its decade.
    assert!(kept(&[30, 100, 150], &[]).contains(&100));
    assert!(kept(&[], &[5]).is_empty());
}

#[test]
fn pruning_removes_the_files_not_kept_and_leaves_plain_json_alone() {
    let dir = scratch("prune");
    let touch = |name: &str| std::fs::write(dir.join(name), b"x").unwrap();
    for iterations in [20_000, 40_000, 60_000, 80_000, 130_000] {
        touch(&StrategyFile::file_name(iterations));
    }
    for iterations in [80_000, 130_000] {
        touch(&crate::checkpoint::file_name(iterations));
    }
    touch(&StrategyFile::plain_file_name(40_000));
    touch(".strategy-000000140000.json.zst.tmp");
    touch("notes.txt");
    let mut removed: Vec<String> = prune(&dir)
        .unwrap()
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    removed.sort();
    assert_eq!(
        removed,
        [
            ".strategy-000000140000.json.zst.tmp",
            "strategy-000000040000.json.zst",
            "strategy-000000060000.json.zst",
        ]
    );
    let mut left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            "checkpoint-000000080000.pkc",
            "checkpoint-000000130000.pkc",
            "notes.txt",
            "strategy-000000020000.json.zst",
            "strategy-000000040000.json",
            "strategy-000000080000.json.zst",
            "strategy-000000130000.json.zst",
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A two-decision game: the button folds or raises, then the big blind folds or calls.
fn toy(root: [f64; 2], response: [f64; 2]) -> StrategyFile {
    let entry = |token: &str| ActionEntry {
        token: token.to_string(),
        to: None,
    };
    StrategyFile {
        format: STRATEGY_FORMAT,
        config: "T".to_string(),
        iterations: 1,
        seed: 1,
        game: None,
        nodes: vec![
            NodeStrategy {
                path: String::new(),
                actor: "BTN".to_string(),
                actions: vec![entry("f"), entry("r2")],
                strategy: vec![root.to_vec(); NUM_CLASSES],
            },
            NodeStrategy {
                path: "BTN r2".to_string(),
                actor: "BB".to_string(),
                actions: vec![entry("f"), entry("c")],
                strategy: vec![response.to_vec(); NUM_CLASSES],
            },
        ],
    }
}

#[test]
fn the_distance_weighs_each_decision_by_its_reach() {
    let a = toy([1.0, 0.0], [0.5, 0.5]);
    let b = toy([0.0, 1.0], [0.5, 0.5]);
    // The root differs by 2 for every class and is always reached; the response is the same,
    // and reached by the mean strategies half the time: (1 x 2 + 0.5 x 0) / 1.5.
    let d = distance(&a, &b).unwrap();
    assert!((d.mean - 4.0 / 3.0).abs() < 1e-12, "{}", d.mean);
    assert_eq!(d.nodes[1].0, "BTN r2");
    assert!((d.nodes[1].1 - 0.5).abs() < 1e-12);
    assert_eq!(distance(&a, &a).unwrap().mean, 0.0);
    assert_eq!(distance(&b, &a).unwrap().mean, d.mean);

    // A response that differs, but is reached only a quarter of the time.
    let c = toy([0.75, 0.25], [1.0, 0.0]);
    let e = toy([0.75, 0.25], [0.0, 1.0]);
    let d = distance(&c, &e).unwrap();
    assert!((d.mean - (0.25 * 2.0) / 1.25).abs() < 1e-12, "{}", d.mean);
}

#[test]
fn strategies_of_different_games_are_not_compared() {
    let a = toy([1.0, 0.0], [0.5, 0.5]);
    let mut b = a.clone();
    b.config = "U".to_string();
    assert!(distance(&a, &b).is_err());
    let mut c = a.clone();
    c.nodes[1].path = "BTN r3".to_string();
    let error = distance(&a, &c).unwrap_err().to_string();
    assert!(error.contains("`BTN r2`"), "{error}");
}

#[test]
fn a_decision_out_of_pre_order_is_refused_rather_than_counted_as_unreached() {
    // A response listed before the decision it answers: its parent is not on the line yet.
    let mut a = toy([0.75, 0.25], [1.0, 0.0]);
    let mut b = toy([0.75, 0.25], [0.0, 1.0]);
    a.nodes.swap(0, 1);
    b.nodes.swap(0, 1);
    let error = distance(&a, &b).unwrap_err().to_string();
    assert!(
        error.contains("does not follow its parent in pre-order"),
        "{error}"
    );
}

#[test]
fn a_path_finds_its_decision_with_folds_left_out_and_the_range_follows_it() {
    let a = toy([0.25, 0.75], [0.5, 0.5]);
    assert_eq!(a.find("").unwrap().path, "");
    assert_eq!(a.find("btn r2").unwrap().path, "BTN r2");
    assert!(
        a.find("BTN f")
            .unwrap_err()
            .contains("leads to no decision")
    );
    assert!(
        a.find("BTN r3")
            .unwrap_err()
            .contains("the actions there are `f`, `r2`")
    );
    // The big blind's range at its decision is every hand: it has not acted. The button's own
    // range after its raise would be three quarters of every class.
    let range = a.range_at(a.node("BTN r2").unwrap());
    assert_eq!(range[0], 6.0);
    let root = a.range_at(a.node("").unwrap());
    assert_eq!(root.iter().sum::<f64>(), 1326.0);
}

#[test]
fn the_newest_strategy_file_is_the_one_of_most_iterations_compressed_first() {
    let dir = scratch("newest");
    assert_eq!(StrategyFile::newest_in(&dir).unwrap(), None);
    for name in [
        "strategy-000000000900.json.zst",
        "strategy-000000001000.json",
        "checkpoint-000000005000.pkc",
        "strategy-5000.json.zst",
        ".strategy-000000009000.json.zst.tmp",
    ] {
        std::fs::write(dir.join(name), b"").unwrap();
    }
    assert_eq!(
        StrategyFile::newest_in(&dir).unwrap(),
        Some(dir.join("strategy-000000001000.json"))
    );
    std::fs::write(dir.join("strategy-000000001000.json.zst"), b"").unwrap();
    assert_eq!(
        StrategyFile::newest_in(&dir).unwrap(),
        Some(dir.join("strategy-000000001000.json.zst"))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_strategy_file_records_the_game_it_was_solved_in() {
    let game = heads_up();
    let mut solver = Solver::new(&game, &HandCategories, SolveParams::default()).unwrap();
    solver.run(1_000, 1);
    let identity = GameIdentity::of(&solver);
    // The hashes a checkpoint's header holds, and what rebuilds the game beside the config.
    assert_eq!(
        identity,
        GameIdentity {
            config_hash: checkpoint::config_hash(game.config()),
            game_hash: checkpoint::game_hash(&game),
            abstraction: HandCategories.fingerprint(),
            buckets: [9, 9, 9],
        }
    );
    let dir = scratch("identity");
    let path = StrategyFile::write(&solver, &dir).unwrap();
    let loaded = StrategyFile::load(&path).unwrap();
    assert_eq!(loaded.game, Some(identity));
    assert_eq!(StrategyFile::of(&solver).game, Some(identity));
    // In the JSON, after the seed and before the nodes, each hash sixteen hex digits.
    let text = String::from_utf8(decompress(&path)).unwrap();
    let expected = format!(
        "\"seed\":1,\"game\":{{\"config_hash\":\"{:016x}\",\"game_hash\":\"{:016x}\",\
         \"abstraction\":\"{:016x}\",\"buckets\":[9,9,9]}},\"nodes\":[",
        identity.config_hash, identity.game_hash, identity.abstraction
    );
    assert!(text.contains(&expected), "{}", &text[..300]);
    // A streamed read finds it too.
    let header = stream(&path, &mut |_, _| Ok(())).unwrap();
    assert_eq!(header.game, Some(identity));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_written_before_files_recorded_their_game_still_loads_without_one() {
    let game = heads_up();
    let mut solver = Solver::new(&game, &HandCategories, SolveParams::default()).unwrap();
    solver.run(1_000, 1);
    let mut file = StrategyFile::of(&solver);
    file.game = None;
    let dir = scratch("no-identity");
    // As a solve wrote it before, plain and compressed: no `game` key at all.
    let text = serde_json::to_string(&file).unwrap();
    assert!(!text.contains("\"game\""));
    let plain = dir.join(StrategyFile::plain_file_name(1_000));
    std::fs::write(&plain, &text).unwrap();
    let compressed = dir.join("old.json.zst");
    file.save(&compressed).unwrap();
    for path in [&plain, &compressed] {
        let loaded = StrategyFile::load(path).unwrap();
        assert_eq!(loaded.game, None);
        assert_eq!(loaded, file);
        assert_eq!(stream(path, &mut |_, _| Ok(())).unwrap().game, None);
        // Its change against the solver is still taken.
        assert_eq!(change_since(path, &solver).unwrap().mean, 0.0);
    }
    // A hash that is not sixteen hex digits does not read.
    let bad = text.replacen(
        "\"seed\":1,",
        "\"seed\":1,\"game\":{\"config_hash\":\"12\",\"game_hash\":\"0000000000000000\",\
         \"abstraction\":\"0000000000000000\",\"buckets\":[9,9,9]},",
        1,
    );
    let bad_path = dir.join("bad.json");
    std::fs::write(&bad_path, bad).unwrap();
    assert!(matches!(
        StrategyFile::load(&bad_path),
        Err(StrategyError::Json { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn strategies_of_one_config_name_and_another_config_hash_are_not_compared() {
    let identity = |config_hash: u64, game_hash: u64| GameIdentity {
        config_hash,
        game_hash,
        abstraction: 3,
        buckets: [9, 9, 9],
    };
    let mut a = toy([1.0, 0.0], [0.5, 0.5]);
    let mut b = toy([0.0, 1.0], [0.5, 0.5]);
    a.game = Some(identity(1, 10));
    b.game = Some(identity(2, 10));
    match distance(&a, &b) {
        Err(StrategyError::Different { reason }) => assert!(
            reason.contains("config hash is 0000000000000001 and the other's 0000000000000002"),
            "{reason}"
        ),
        other => panic!("expected different games, got {other:?}"),
    }
    // One config hash and another game hash, or a file that records none: compared.
    b.game = Some(identity(1, 11));
    assert!((distance(&a, &b).unwrap().mean - 4.0 / 3.0).abs() < 1e-12);
    b.game = None;
    assert!((distance(&a, &b).unwrap().mean - 4.0 / 3.0).abs() < 1e-12);
}
