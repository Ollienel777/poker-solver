use pk_game::GameConfig;

use super::*;
use crate::abstraction::HandCategories;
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
    let path =
        std::env::temp_dir().join(format!("pk-preflop-strategy-{}.json", std::process::id()));
    file.save(&path).unwrap();
    assert_eq!(StrategyFile::load(&path).unwrap(), file);
    let _ = std::fs::remove_file(&path);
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
