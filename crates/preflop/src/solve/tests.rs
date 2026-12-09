use pk_core::NUM_CLASSES;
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

/// Small epochs, so that a short run crosses several discounts.
fn params(seed: u64) -> SolveParams {
    SolveParams {
        seed,
        discount_every: 300,
        discount_epochs: 4,
        strategy_interval: 1,
    }
}

fn root(game: &Game) -> Decision {
    match game.node(Game::ROOT) {
        Node::Decision(decision) => decision,
        node => panic!("the root is a decision: {node:?}"),
    }
}

#[test]
fn the_same_seed_gives_the_same_bits() {
    let game = heads_up();
    let run = |seed: u64| {
        let mut solver = Solver::new(&game, &HandCategories, params(seed)).unwrap();
        solver.run(2_000, 1);
        (solver.regrets(), solver.strategy_sums())
    };
    let first = run(7);
    assert_eq!(first, run(7));
    assert_ne!(first, run(8));
    // Something was learned: regrets moved, and every preflop row was averaged.
    assert!(first.0.iter().any(|&r| r != 0));
    assert!(first.1.iter().all(|&s| s >= 0.0));
}

#[test]
fn a_run_in_pieces_is_the_run_in_one() {
    // Pieces that end inside an epoch, on an epoch's end, and past the discounted epochs.
    let game = heads_up();
    let mut whole = Solver::new(&game, &HandCategories, params(3)).unwrap();
    whole.run(1_700, 1);
    let mut pieces = Solver::new(&game, &HandCategories, params(3)).unwrap();
    for piece in [100, 200, 300, 450, 650] {
        pieces.run(piece, 1);
    }
    assert_eq!(pieces.iterations(), 1_700);
    assert_eq!(whole.regrets(), pieces.regrets());
    assert_eq!(whole.strategy_sums(), pieces.strategy_sums());
}

#[test]
fn restoring_a_saved_state_continues_the_run() {
    let game = heads_up();
    let mut whole = Solver::new(&game, &HandCategories, params(5)).unwrap();
    whole.run(1_000, 1);
    let mut first = Solver::new(&game, &HandCategories, params(5)).unwrap();
    first.run(600, 1);
    let (regrets, sums) = (first.regrets(), first.strategy_sums());
    let mut second = Solver::new(&game, &HandCategories, params(5)).unwrap();
    second.restore(600, &regrets, &sums);
    second.run(400, 1);
    assert_eq!(whole.regrets(), second.regrets());
    assert_eq!(whole.strategy_sums(), second.strategy_sums());
}

#[test]
fn an_epochs_end_scales_every_value() {
    // One iteration short of the first epoch's end, and at it: the last iteration's own
    // updates aside, every value is halved, the factor 1 / 2 of epoch 1.
    let game = heads_up();
    let mut solver = Solver::new(&game, &HandCategories, params(11)).unwrap();
    solver.run(299, 1);
    let before = solver.strategy_sums();
    solver.run(1, 1);
    let after = solver.strategy_sums();
    // The strategy pass adds at most 1 to a row's sum per iteration, so each value is at most
    // (before + 1) / 2 and at least before / 2.
    for (b, a) in before.iter().zip(&after) {
        assert!(
            *a >= b / 2.0 - 1e-9 && *a <= (b + 1.0) / 2.0 + 1e-9,
            "{b} -> {a}"
        );
    }
}

#[test]
fn strategies_are_distributions_and_threads_run() {
    let game = heads_up();
    let mut solver = Solver::new(&game, &HandCategories, params(1)).unwrap();
    solver.run(20_000, 4);
    assert_eq!(solver.iterations(), 20_000);
    let root = root(&game);
    let mut average = vec![0.0; root.actions as usize];
    for class in 0..NUM_CLASSES {
        solver.average_strategy(&root, class, &mut average);
        assert!((average.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        solver.current_strategy(&root, class, &mut average);
        assert!((average.iter().sum::<f64>() - 1.0).abs() < 1e-9);
    }
}

#[test]
fn deals_are_distinct_cards_and_classes_follow_the_cards() {
    let mut rng = ChaCha8Rng::seed_from_u64(9);
    for _ in 0..2_000 {
        let mut copy = rng.clone();
        let deal = Deal::draw(&mut rng, 3, Some(&HandCategories));
        // Redo the shuffle by hand: 11 distinct cards.
        let mut deck: Vec<usize> = (0..NUM_CARDS).collect();
        for i in 0..11 {
            let j = i + uniform(&mut copy, NUM_CARDS - i);
            deck.swap(i, j);
        }
        let mut seen = std::collections::HashSet::new();
        assert!(deck[..11].iter().all(|&c| seen.insert(c)));
        for seat in 0..3 {
            let combo = Combo::new(
                Card::from_index(deck[2 * seat]),
                Card::from_index(deck[2 * seat + 1]),
            );
            assert_eq!(deal.classes[seat] as usize, HandClass::of(combo).index());
        }
    }
}

#[test]
fn a_draw_never_takes_an_action_of_probability_zero() {
    let mut rng = ChaCha8Rng::seed_from_u64(2);
    let mut counts = [0usize; 4];
    for _ in 0..40_000 {
        counts[sample(&mut rng, &[0.25, 0.0, 0.75, 0.0])] += 1;
    }
    assert_eq!((counts[1], counts[3]), (0, 0));
    let share = counts[0] as f64 / 40_000.0;
    assert!((share - 0.25).abs() < 0.01, "{share}");
}

#[test]
fn a_game_with_other_bucket_counts_is_refused() {
    let game = Game::new(&load("hu"), [200, 200, 200], Game::DEFAULT_MAX_MEMORY).unwrap();
    assert_eq!(
        Solver::new(&game, &HandCategories, SolveParams::default()).err(),
        Some(SolveError::Buckets {
            game: [200, 200, 200],
            abstraction: [9, 9, 9],
        })
    );
    let game = heads_up();
    let zero = SolveParams {
        discount_every: 0,
        ..SolveParams::default()
    };
    assert!(Solver::new(&game, &HandCategories, zero).is_err());
}

#[test]
fn a_deadline_stops_the_run_between_iterations_and_the_run_carries_on() {
    use std::time::{Duration, Instant};
    let game = heads_up();
    // A deadline already past runs nothing.
    let mut solver = Solver::new(&game, &HandCategories, params(6)).unwrap();
    assert_eq!(solver.run_until(1_000, 1, Some(Instant::now())), 0);
    assert_eq!(solver.iterations(), 0);
    // A near one stops a long run early, and the run is the next iterations in order: carried
    // on to 1,500, it is the run of 1,500 in one, bit for bit.
    let ran = solver.run_until(
        u64::MAX / 2,
        1,
        Some(Instant::now() + Duration::from_millis(30)),
    );
    assert!(ran > 0 && ran < 1_000_000, "{ran}");
    assert_eq!(solver.iterations(), ran);
    if ran < 1_500 {
        solver.run(1_500 - ran, 1);
        let mut whole = Solver::new(&game, &HandCategories, params(6)).unwrap();
        whole.run(1_500, 1);
        assert_eq!(whole.regrets(), solver.regrets());
        assert_eq!(whole.strategy_sums(), solver.strategy_sums());
    }
    // On threads the count is the iterations run, all of them in order from the first.
    let mut threaded = Solver::new(&game, &HandCategories, params(6)).unwrap();
    let ran = threaded.run_until(
        u64::MAX / 2,
        4,
        Some(Instant::now() + Duration::from_millis(30)),
    );
    assert!(ran > 0, "{ran}");
    assert_eq!(threaded.iterations(), ran);
    // With no deadline it runs them all.
    assert_eq!(threaded.run_until(500, 4, None), 500);
}
