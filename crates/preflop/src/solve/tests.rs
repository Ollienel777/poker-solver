use std::collections::HashSet;

use pk_core::NUM_CLASSES;
use pk_game::GameConfig;

use super::*;
use crate::abstraction::{FNV_OFFSET, HandCategories, fnv1a};
use crate::game::tests::{BTN_OPEN, CO_OPEN, at, flop, four_handed};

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
fn a_heads_up_solve_is_the_one_before_trees_were_shared_bit_for_bit() {
    // No two flops of `configs/hu.toml` share a postflop tree, so its game is the one built
    // with a tree under every flop, and a solve of it is the same bit for bit. The hashes were
    // recorded at adf81ab, the commit before trees were shared, from the same run.
    let game = heads_up();
    let mut solver = Solver::new(&game, &HandCategories, params(7)).unwrap();
    solver.run(5_000, 1);
    let regrets = solver
        .regrets()
        .iter()
        .fold(FNV_OFFSET, |hash, r| fnv1a(hash, &r.to_le_bytes()));
    let sums = solver.strategy_sums().iter().fold(FNV_OFFSET, |hash, s| {
        fnv1a(hash, &s.to_bits().to_le_bytes())
    });
    assert_eq!(
        (regrets, sums),
        (0x12ff_b689_7d06_5a24, 0x5769_bb1a_4180_85a2),
        "{regrets:#018x} {sums:#018x}"
    );
}

/// The regret pass of `seat` from the game's node `node`, on the generator of seed 11, with
/// its regrets added at its end; returns its value.
fn pass(solver: &Solver, node: u32, seat: usize, deal: &Deal) -> f64 {
    let mut rng = ChaCha8Rng::seed_from_u64(11);
    let mut pending = Pending::new();
    let value = solver.regret_walk(node, seat, None, deal, &mut rng, &mut pending);
    solver.add_pending(&mut pending);
    value
}

#[test]
fn two_lines_that_share_a_postflop_tree_read_and_write_its_rows() {
    // The CO's open and the button's, each called by the BB with the SB folded, reach one tree:
    // the BB is its player 0 on both lines, and player 1 is the CO on one and the button on the
    // other.
    let game = Game::new(&four_handed(), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    let (co_flop, button_flop) = (at(&game, CO_OPEN), at(&game, BTN_OPEN));
    let (_, root) = flop(&game, CO_OPEN);
    assert_eq!(flop(&game, BTN_OPEN).1, root);
    // A deal, and the same cards with the CO's and the button's hands swapped, so that player 1
    // holds the same hand on both lines, and so does the BB.
    let mut rng = ChaCha8Rng::seed_from_u64(3);
    let deal = Deal::draw(&mut rng, 4, Some(&HandCategories));
    let mut swapped = deal;
    swapped.classes.swap(2, 3);
    swapped.buckets.swap(2, 3);
    swapped.ranks.swap(2, 3);
    let fresh = || Solver::new(&game, &HandCategories, params(1)).unwrap();

    // From fresh rows, the CO's pass on its line and the button's on its own write the same
    // regrets to the same entries: the rows are the tree's, whichever seat plays them, and the
    // payoffs of the players still in are the same on both lines.
    let (co, button) = (fresh(), fresh());
    let value = pass(&co, co_flop, 2, &deal);
    assert_eq!(pass(&button, button_flop, 3, &swapped), value);
    assert_eq!(co.regrets(), button.regrets());
    // Those are the rows of the bucket player 1 holds, at player 1's decisions in the tree.
    let mut rows = HashSet::new();
    let mut stack = vec![root];
    while let Some(index) = stack.pop() {
        match game.node(index) {
            Node::Decision(decision) => {
                if decision.actor == 1 {
                    let k = decision.actions as usize;
                    let first = decision.regrets as usize + deal.row(&decision, 2) * k;
                    rows.extend(first..first + k);
                }
                stack.extend(game.children(&decision));
            }
            Node::Chance { child } => stack.push(child),
            _ => {}
        }
    }
    let written: HashSet<usize> = (co.regrets().iter().enumerate())
        .filter(|&(_, &regret)| regret != 0)
        .map(|(entry, _)| entry)
        .collect();
    assert!(!written.is_empty());
    assert!(written.is_subset(&rows), "{written:?}");

    // Each line reads what the other wrote: the button's pass after the CO's is the CO's made
    // twice, and its value is not the first pass's, since it played what that one wrote.
    let (both, twice) = (fresh(), fresh());
    pass(&both, co_flop, 2, &deal);
    let second = pass(&both, button_flop, 3, &swapped);
    pass(&twice, co_flop, 2, &deal);
    assert_eq!(pass(&twice, co_flop, 2, &deal), second);
    assert_eq!(both.regrets(), twice.regrets());
    assert_ne!(second, value);

    // Within one pass that reaches the tree by both lines, the rows are played at the strategy
    // they had when the pass began on both, and take the sum of both lines' regrets: here twice
    // the first's. Added as each line found them, the second would have played the first's,
    // which is `both`.
    let one_pass = fresh();
    let mut pending = Pending::new();
    for (node, seat, deal) in [(co_flop, 2, &deal), (button_flop, 3, &swapped)] {
        let mut rng = ChaCha8Rng::seed_from_u64(11);
        let found = one_pass.regret_walk(node, seat, None, deal, &mut rng, &mut pending);
        assert_eq!(found, value);
    }
    one_pass.add_pending(&mut pending);
    let doubled: Vec<i32> = co.regrets().iter().map(|r| 2 * r).collect();
    assert_eq!(one_pass.regrets(), doubled);
    assert_ne!(one_pass.regrets(), both.regrets());
}

#[test]
fn one_pass_can_reach_a_shared_row_by_two_lines() {
    // Why a pass sets its regrets aside (DECISIONS P112). At 5 players, the CO that calls the
    // HJ's open, then calls the button's 3-bet in position, reaches the flop the CO reaches by
    // 3-betting itself and being called by the button and the HJ: 7.5bb from each of the three,
    // the blinds' 1.5bb dead. One regret pass of the CO explores both its call and its 3-bet, so
    // it can reach the shared tree's rows of player 1, the CO on both lines, twice.
    let path = format!("{}/../../configs/a.toml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap();
    let config = GameConfig::from_toml(&text.replacen("players = 8", "players = 5", 1)).unwrap();
    let game = Game::new(&config, [1, 1, 1], Game::DEFAULT_MAX_MEMORY).unwrap();
    let called = flop(&game, "HJ r2.5, CO c, BTN r3, SB f, BB f, HJ c, CO c");
    let raised = flop(&game, "HJ r2.5, CO r3, BTN c, SB f, BB f, HJ c");
    assert_eq!(called.1, raised.1);
    for (line, _) in [called, raised] {
        let line = game.line(line);
        assert_eq!(&line.seats[..3], &[2, 3, 4]);
        assert_eq!(&line.put_in[..5], &[50, 100, 750, 750, 750]);
    }
}

#[test]
fn a_multiway_game_with_shared_trees_solves_to_the_same_bits_every_time() {
    let game = Game::new(&four_handed(), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    let run = |pieces: &[u64]| {
        let mut solver = Solver::new(&game, &HandCategories, params(2)).unwrap();
        for &piece in pieces {
            solver.run(piece, 1);
        }
        (solver.regrets(), solver.strategy_sums())
    };
    let whole = run(&[1_000]);
    assert_eq!(whole, run(&[1_000]));
    assert_eq!(whole, run(&[250, 50, 700]));
    assert!(whole.0.iter().any(|&r| r != 0));
    let mut threaded = Solver::new(&game, &HandCategories, params(2)).unwrap();
    threaded.run(1_000, 4);
    assert_eq!(threaded.iterations(), 1_000);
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
