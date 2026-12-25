use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::abstraction::HandCategories;
use crate::export::{ActionEntry, STRATEGY_FORMAT};
use crate::game::Game;
use crate::game::tests::three_handed;
use crate::solve::{SolveParams, Solver};

fn load(name: &str) -> GameConfig {
    let path = format!("{}/../../configs/{name}.toml", env!("CARGO_MANIFEST_DIR"));
    GameConfig::load(&path).unwrap_or_else(|err| panic!("{path} should load: {err}"))
}

fn tree(config: &GameConfig) -> PreflopTree {
    PreflopTree::build(config, PreflopTree::DEFAULT_MAX_NODES).unwrap()
}

fn named(found: &[Formation], name: &str) -> Formation {
    found
        .iter()
        .find(|formation| formation.name == name)
        .unwrap_or_else(|| panic!("no formation {name}"))
        .clone()
}

/// An empty folder of its own under the system's temporary folder.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pk-preflop-formation-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_heads_up_tree_has_seven_formations_with_their_pots_and_stacks() {
    let config = load("hu");
    let found = formations(&config, &tree(&config)).unwrap();
    let got: Vec<(&str, &str, Chips, Chips, bool)> = found
        .iter()
        .map(|f| {
            (
                f.name.as_str(),
                f.line.as_str(),
                f.pot,
                f.effective_stack,
                f.clean,
            )
        })
        .collect();
    // By hand: the BB raises a limp to 3.5bb, a 3-bet in position is 3x and out of position 4x
    // the raise faced, and a 4-bet 2.3x; 100bb stacks, no ante.
    assert_eq!(
        got,
        [
            ("BB_vs_BTN_LP", "BTN c, BB x", 200, 9900, true),
            ("BB_vs_BTN_SRP", "BTN c, BB r3.5, BTN c", 700, 9650, true),
            (
                "BTN_vs_BB_3BP",
                "BTN c, BB r3.5, BTN r3, BB c",
                2100,
                8950,
                true
            ),
            (
                "BB_vs_BTN_4BP",
                "BTN c, BB r3.5, BTN r3, BB r2.3, BTN c",
                4830,
                7585,
                true
            ),
            ("BTN_vs_BB_SRP", "BTN r2.5, BB c", 500, 9750, true),
            ("BB_vs_BTN_3BP", "BTN r2.5, BB r4, BTN c", 2000, 9000, true),
            (
                "BTN_vs_BB_4BP",
                "BTN r2.5, BB r4, BTN r2.3, BB c",
                4600,
                7700,
                true
            ),
        ]
    );
    let srp = named(&found, "BTN_vs_BB_SRP");
    assert_eq!(
        (srp.oop_position, srp.ip_position),
        (Position::Bb, Position::Btn)
    );
    assert_eq!((srp.oop, srp.ip), (0, 1));
    assert_eq!(srp.kind, PotKind::Single);
    // Limped: the player first to act after the flop is named first.
    let limped = named(&found, "BB_vs_BTN_LP");
    assert_eq!(limped.kind, PotKind::Limped);
    assert_eq!(limped.oop_position, Position::Bb);
}

#[test]
fn lines_that_share_a_name_at_three_seats_are_numbered_after_the_clean_one() {
    let config = three_handed();
    let found = formations(&config, &tree(&config)).unwrap();
    assert_eq!(found.len(), 25);
    // The planner's colliding pair: the clean line keeps the bare name.
    let clean = named(&found, "BB_vs_SB_3BP");
    assert_eq!(clean.line, "BTN f, SB r3, BB r3, SB c");
    assert_eq!((clean.pot, clean.effective_stack), (1800, 9100));
    assert!(clean.clean);
    let squeezed = named(&found, "BB_vs_SB_3BP_2");
    assert_eq!(squeezed.line, "BTN r2.5, SB c, BB r4, BTN f, SB c");
    assert_eq!((squeezed.pot, squeezed.effective_stack), (2250, 9000));
    assert!(!squeezed.clean);
    assert_eq!(squeezed.base, "BB_vs_SB_3BP");
    assert!(!found.iter().any(|f| f.name == "BB_vs_SB_3BP_3"));

    // Three lines of one name, the clean one first in pre-order and the others in order.
    let lines: Vec<(&str, &str)> = found
        .iter()
        .filter(|f| f.base == "SB_vs_BB_4BP")
        .map(|f| (f.name.as_str(), f.line.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            ("SB_vs_BB_4BP", "BTN f, SB r3, BB r3, SB r2.3, BB c"),
            (
                "SB_vs_BB_4BP_2",
                "BTN r2.5, SB c, BB r4, BTN f, SB r2.3, BB c"
            ),
            (
                "SB_vs_BB_4BP_3",
                "BTN r2.5, SB c, BB r4, BTN c, SB r2.3, BB c, BTN f"
            ),
        ]
    );

    // A name with no clean line: the BTN called the SB's 4-bet after the BB cold-called, so the
    // first line of the name in pre-order, its only one here, takes the bare name.
    let unclean = named(&found, "BB_vs_BTN_4BP");
    assert!(!unclean.clean);
    assert_eq!(unclean.line, "BTN r2.5, SB r4, BB r2.3, BTN c, SB f");
    // A cold-called 4-bet the opener folds to is named for the 4-bettor and the caller.
    assert_eq!(
        named(&found, "SB_vs_BTN_4BP").line,
        "BTN r2.5, SB c, BB r4, BTN c, SB r2.3, BB f, BTN c"
    );
}

/// Checks the naming rule of the module documentation on every formation of `found`.
fn check_names(found: &[Formation]) {
    let names: BTreeSet<&str> = found.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names.len(), found.len(), "names are unique");
    let mut by_base: BTreeMap<&str, Vec<&Formation>> = BTreeMap::new();
    for formation in found {
        by_base.entry(&formation.base).or_default().push(formation);
    }
    for (base, lines) in by_base {
        let bare = lines
            .iter()
            .position(|f| f.name == base)
            .unwrap_or_else(|| panic!("{base} has no line with the bare name"));
        let expected = lines.iter().position(|f| f.clean).unwrap_or(0);
        assert_eq!(
            bare, expected,
            "{base}: the bare name goes to the first clean line"
        );
        let rest: Vec<&str> = lines
            .iter()
            .enumerate()
            .filter(|&(at, _)| at != bare)
            .map(|(_, f)| f.name.as_str())
            .collect();
        let numbered: Vec<String> = (2..=lines.len()).map(|n| format!("{base}_{n}")).collect();
        assert_eq!(
            rest, numbered,
            "{base}: the others are numbered in pre-order"
        );
    }
}

#[test]
fn every_config_names_each_heads_up_flop_once() {
    let config = three_handed();
    check_names(&formations(&config, &tree(&config)).unwrap());
    for (name, count) in [
        ("hu", 7),
        ("a", 21_538),
        ("b", 21_538),
        ("c", 6_676),
        ("d", 21_567),
    ] {
        let config = load(name);
        let tree = tree(&config);
        let found = formations(&config, &tree).unwrap();
        // As many as the tree's heads-up flops, which estimate-preflop counts.
        assert_eq!(found.len(), count, "config {name}");
        assert_eq!(found.len(), tree.counts().flops[2], "config {name}");
        check_names(&found);
        for formation in &found {
            let suffix = formation.base.rsplit('_').next().unwrap();
            assert_eq!(suffix, formation.kind.suffix());
            assert!(formation.oop < formation.ip);
            assert_eq!(tree.path(formation.terminal), formation.line);
        }
        // Config A's 8-handed button open, called by the BB, as the reference file names it.
        if name == "a" {
            let srp = named(&found, "BTN_vs_BB_SRP");
            assert_eq!(
                srp.line,
                "UTG f, UTG1 f, LJ f, HJ f, CO f, BTN r2.5, SB f, BB c"
            );
            assert_eq!((srp.pot, srp.effective_stack), (550, 9750));
            assert!(srp.clean);
        }
    }
}

#[test]
fn a_line_past_the_four_bet_is_refused() {
    let mut config = load("hu");
    // Without the all-in threshold, a 5-bet called leaves chips behind.
    config.preflop.allin_threshold = 1.0;
    config.preflop.fourbet = 2.0;
    let error = formations(&config, &tree(&config)).unwrap_err();
    assert!(
        matches!(error, FormationError::PastFourBet { raises: 4, .. }),
        "{error}"
    );
}

/// A strategy of the tree with every probability made up from `seed`, and some zero: distinct
/// numbers whose products no rounding hides.
fn made_up(config: &GameConfig, tree: &PreflopTree, seed: u64) -> StrategyFile {
    let mut state = seed;
    let mut draw = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 11) as f64 / (1u64 << 53) as f64) + 1e-3
    };
    let mut nodes = Vec::new();
    for (index, node) in tree.nodes().iter().enumerate() {
        let PreflopNode::Player { actor, actions, .. } = node else {
            continue;
        };
        let strategy = (0..NUM_CLASSES)
            .map(|class| {
                let mut row: Vec<f64> = actions.iter().map(|_| draw()).collect();
                // Every eleventh class never takes the last action.
                if class % 11 == 0 {
                    *row.last_mut().unwrap() = 0.0;
                }
                let sum: f64 = row.iter().sum();
                row.iter().map(|p| p / sum).collect()
            })
            .collect();
        nodes.push(NodeStrategy {
            path: tree.path(index as u32),
            actor: tree.positions()[*actor as usize].to_string(),
            actions: actions
                .iter()
                .map(|&action| ActionEntry {
                    token: action.to_string(),
                    to: action.to(),
                })
                .collect(),
            strategy,
        });
    }
    StrategyFile {
        format: STRATEGY_FORMAT,
        config: config.name.clone(),
        iterations: 1,
        seed,
        nodes,
    }
}

/// The oracle: each seat's range at a formation's flop, from the line's items one by one, each
/// looked up in the file by its path, with no walk of the tree.
fn naive(file: &StrategyFile, positions: &[Position], line: &str) -> Vec<[f64; NUM_CLASSES]> {
    let mut ranges = vec![[1.0f64; NUM_CLASSES]; positions.len()];
    let mut path = String::new();
    for item in line.split(", ") {
        let node = file.node(&path).expect("every prefix is a decision");
        let (position, token) = item.split_once(' ').unwrap();
        assert_eq!(node.actor, position);
        let seat = positions.iter().position(|p| p.name() == position).unwrap();
        let k = node.actions.iter().position(|a| a.token == token).unwrap();
        for class in 0..NUM_CLASSES {
            ranges[seat][class] *= node.strategy[class][k];
        }
        path = if path.is_empty() {
            item.to_string()
        } else {
            format!("{path}, {item}")
        };
    }
    ranges
}

/// Checks every formation's ranges and range file against the oracle, to the bit.
fn check_against_oracle(
    config: &GameConfig,
    found: &[Formation],
    file: &StrategyFile,
    reach: &[Reach],
) -> usize {
    let positions = config.positions();
    let source = Source {
        file: "test".to_string(),
        iterations: file.iterations,
        seed: file.seed,
    };
    let mut written = 0;
    for (formation, reach) in found.iter().zip(reach) {
        let expected = naive(file, positions, &formation.line);
        assert_eq!(reach.ranges, expected, "{}", formation.name);
        let share = |range: &[f64; NUM_CLASSES]| {
            (0..NUM_CLASSES)
                .map(|c| range[c] * HandClass::from_index(c).num_combos() as f64)
                .sum::<f64>()
                / 1326.0
        };
        let product: f64 = expected.iter().map(share).product();
        assert_eq!(reach.reach, product);
        let Some(range_file) = formation.range_file(config, reach, &source) else {
            assert!(
                expected.iter().any(|r| r.iter().all(|&w| w == 0.0)),
                "{} is skipped only when a seat's range is empty",
                formation.name
            );
            continue;
        };
        written += 1;
        for (player, seat) in [
            (&range_file.oop, formation.oop),
            (&range_file.ip, formation.ip),
        ] {
            assert_eq!(player.position, positions[seat as usize]);
            for class in HandClass::all() {
                for combo in class.combos() {
                    assert_eq!(
                        player.range.weight(combo).to_bits(),
                        (expected[seat as usize][class.index()] as f32).to_bits(),
                        "{} {class}",
                        formation.name
                    );
                }
            }
        }
        range_file.check(config).unwrap();
        let text = range_file.to_toml();
        assert_eq!(RangeFile::from_toml(&text).unwrap(), range_file);
        assert_eq!(range_file.formation, formation.name);
        assert_eq!(range_file.line, formation.line);
        assert_eq!(range_file.config, config.name.to_ascii_lowercase());
    }
    written
}

#[test]
fn made_up_strategies_give_the_oracles_ranges_to_the_bit() {
    for config in [load("hu"), three_handed()] {
        let tree = tree(&config);
        let found = formations(&config, &tree).unwrap();
        let file = made_up(&config, &tree, 7);
        let reach = reach_in(&config, &tree, &found, &file).unwrap();
        let written = check_against_oracle(&config, &found, &file, &reach);
        assert_eq!(written, found.len(), "every line is reached");
        // Streamed from a file, the same numbers.
        let dir = scratch(&format!("made-up-{}", config.name));
        let path = dir.join(StrategyFile::file_name(1));
        file.save(&path).unwrap();
        let (streamed, source) = reach_from(&config, &tree, &found, &path).unwrap();
        assert_eq!(streamed, reach);
        assert_eq!(
            source.to_string(),
            "exported from strategy-000000000001.json.zst, 1 iterations, seed 7"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_line_a_seat_never_plays_is_skipped() {
    let config = three_handed();
    let tree = tree(&config);
    let found = formations(&config, &tree).unwrap();
    let mut file = made_up(&config, &tree, 3);
    // The button never folds first: every line that starts `BTN f` is unreached, though the
    // two players in the pot still hold hands.
    let root = &mut file.nodes[0];
    assert_eq!(root.actions[0].token, "f");
    for row in &mut root.strategy {
        let fold = row[0];
        row[0] = 0.0;
        row[1] += fold;
    }
    let reach = reach_in(&config, &tree, &found, &file).unwrap();
    let source = Source {
        file: "test".to_string(),
        iterations: 1,
        seed: 3,
    };
    for (formation, reach) in found.iter().zip(&reach) {
        let skipped = formation.range_file(&config, reach, &source).is_none();
        assert_eq!(
            skipped,
            formation.line.starts_with("BTN f"),
            "{}",
            formation.name
        );
        assert_eq!(skipped, reach.reach == 0.0);
    }
    let written = check_against_oracle(&config, &found, &file, &reach);
    assert_eq!(written, 18);
}

#[test]
fn a_heads_up_solve_exports_the_oracles_ranges_and_the_files_check() {
    let config = load("hu");
    let game = Game::new(&config, [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    let mut solver = Solver::new(&game, &HandCategories, SolveParams::default()).unwrap();
    solver.run(5_000, 1);
    let dir = scratch("solve");
    let path = StrategyFile::write(&solver, &dir).unwrap();
    assert_eq!(StrategyFile::newest_in(&dir).unwrap(), Some(path.clone()));
    let file = StrategyFile::load(&path).unwrap();

    let tree = game.preflop_tree();
    let found = formations(&config, tree).unwrap();
    let (reach, source) = reach_from(&config, tree, &found, &path).unwrap();
    assert_eq!((source.iterations, source.seed), (5_000, 1));
    let written = check_against_oracle(&config, &found, &file, &reach);
    assert!(written > 0);
    // Twice, the same bits.
    assert_eq!(reach_from(&config, tree, &found, &path).unwrap().0, reach);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_strategy_of_another_tree_is_refused() {
    let hu = load("hu");
    let hu_tree = tree(&hu);
    let found = formations(&hu, &hu_tree).unwrap();
    let file = made_up(&hu, &hu_tree, 1);
    let mismatch = |file: &StrategyFile, config: &GameConfig| {
        let tree = PreflopTree::build(config, PreflopTree::DEFAULT_MAX_NODES).unwrap();
        let found = formations(config, &tree).unwrap();
        match reach_in(config, &tree, &found, file) {
            Err(FormationError::Mismatch { reason }) => reason,
            other => panic!("expected a mismatch, got {other:?}"),
        }
    };
    // Another config.
    let reason = mismatch(&file, &three_handed());
    assert!(reason.contains("of config HU, not A"), "{reason}");
    // The same name with another open: the paths differ.
    let mut other = hu.clone();
    other.preflop.open = 3.0;
    let reason = mismatch(&file, &other);
    assert!(reason.contains("where the tree has"), "{reason}");
    // A decision missing, or one too many.
    let mut short = file.clone();
    short.nodes.pop();
    let reason = mismatch(&short, &hu);
    assert!(reason.contains("the tree has more"), "{reason}");
    let mut long = file.clone();
    long.nodes.push(file.nodes[0].clone());
    assert!(mismatch(&long, &hu).contains("more than the tree's"));
    // A row of the wrong length.
    let mut ragged = file.clone();
    ragged.nodes[1].strategy[5].pop();
    assert!(mismatch(&ragged, &hu).contains("is not 169 rows"));
    // The file as given still works.
    assert!(reach_in(&hu, &hu_tree, &found, &file).is_ok());
}
