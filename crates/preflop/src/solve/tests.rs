use std::collections::HashSet;

use pk_core::NUM_CLASSES;
use pk_game::GameConfig;

use super::*;
use crate::abstraction::{FNV_OFFSET, HandCategories, fnv1a};
use crate::game::tests::{
    BTN_OPEN, CO_OPEN, at, flop, four_handed, rake_free, three_handed, three_handed_short,
};
use crate::game::{Terminal, TerminalKind, rake_on};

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
    // Nothing is looked up yet, so swapping the cards swaps the buckets the walk will read.
    assert_eq!(deal.looked_up.get(), 0);
    let mut swapped = deal.clone();
    swapped.classes.swap(2, 3);
    swapped.holes.swap(2, 3);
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
fn deals_are_distinct_cards_and_classes_and_buckets_follow_the_cards() {
    let mut rng = ChaCha8Rng::seed_from_u64(9);
    for seats in [3, 8] {
        let cards = 2 * seats + 5;
        for _ in 0..2_000 {
            let mut copy = rng.clone();
            let deal = Deal::draw(&mut rng, seats, Some(&HandCategories));
            // The lookups draw nothing: the generator is where the shuffle left it.
            let after = rng.clone();
            deal.look_up_every_bucket();
            assert_eq!(rng, after);
            // Redo the shuffle by hand: distinct cards.
            let mut deck: Vec<usize> = (0..NUM_CARDS).collect();
            for i in 0..cards {
                let j = i + uniform(&mut copy, NUM_CARDS - i);
                deck.swap(i, j);
            }
            let mut seen = std::collections::HashSet::new();
            assert!(deck[..cards].iter().all(|&c| seen.insert(c)));
            let set = |cards: &[usize]| {
                (cards.iter()).fold(CardSet::EMPTY, |set, &c| {
                    union(set, CardSet::single(Card::from_index(c)))
                })
            };
            for seat in 0..seats {
                let combo = Combo::new(
                    Card::from_index(deck[2 * seat]),
                    Card::from_index(deck[2 * seat + 1]),
                );
                assert_eq!(deal.classes[seat] as usize, HandClass::of(combo).index());
                // Each bucket is the abstraction's for the seat's cards and the street's board,
                // as the eager deal looked it up.
                let hole = set(&deck[2 * seat..2 * seat + 2]);
                for street in Street::ALL {
                    let board = set(&deck[2 * seats..2 * seats + 3 + street_index(street)]);
                    assert_eq!(
                        deal.bucket(street, seat),
                        HandCategories.bucket(street, hole, board)
                    );
                }
            }
        }
    }
}

/// An abstraction that counts the buckets looked up in it.
struct Counting<'a> {
    inner: &'a dyn CardAbstraction,
    lookups: std::sync::atomic::AtomicU64,
}

impl CardAbstraction for Counting<'_> {
    fn buckets(&self, street: Street) -> usize {
        self.inner.buckets(street)
    }

    fn bucket(&self, street: Street, hole: CardSet, board: CardSet) -> u16 {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        self.inner.bucket(street, hole, board)
    }

    fn fingerprint(&self) -> u64 {
        self.inner.fingerprint()
    }
}

#[test]
fn a_bucket_is_looked_up_once_and_only_when_read() {
    // In random order, with repeats, each of a deal's buckets is looked up the first time it
    // is read, and gives the same bucket every time.
    let counting = Counting {
        inner: &HandCategories,
        lookups: Default::default(),
    };
    let mut rng = ChaCha8Rng::seed_from_u64(13);
    for _ in 0..500 {
        let deal = Deal::draw(&mut rng, 8, Some(&counting));
        let eager = deal.clone();
        eager.look_up_every_bucket();
        let mut read = 0u32;
        for _ in 0..40 {
            let (seat, s) = (uniform(&mut rng, 8), uniform(&mut rng, 3));
            let before = counting.lookups.load(Ordering::Relaxed);
            let bucket = deal.bucket(Street::ALL[s], seat);
            let looked_up = counting.lookups.load(Ordering::Relaxed) - before;
            let bit = 1 << (3 * seat + s);
            assert_eq!(looked_up, u64::from(read & bit == 0));
            read |= bit;
            assert_eq!(deal.looked_up.get(), read);
            assert_eq!(bucket, eager.buckets[seat][s].get());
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

/// The 3-handed games, SB, BB and button: at 100bb, where three players can see a flop, and at
/// 10bb, where they can be all-in before it; with config A's rake and without.
fn three_handed_games() -> Vec<Game> {
    [
        three_handed(),
        three_handed_short(),
        rake_free(three_handed()),
        rake_free(three_handed_short()),
    ]
    .iter()
    .map(|config| Game::new(config, [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap())
    .collect()
}

#[test]
fn a_3_handed_solve_is_the_same_bits_every_time_and_in_pieces() {
    for game in &three_handed_games()[..2] {
        let run = |seed: u64, pieces: &[u64]| {
            let mut solver = Solver::new(game, &HandCategories, params(seed)).unwrap();
            for &piece in pieces {
                solver.run(piece, 1);
            }
            assert_eq!(solver.iterations(), pieces.iter().sum::<u64>());
            (solver.regrets(), solver.strategy_sums())
        };
        let whole = run(4, &[1_000]);
        assert_eq!(whole, run(4, &[1_000]));
        // Pieces that end inside an epoch, on an epoch's end, and past the discounted epochs.
        assert_eq!(whole, run(4, &[100, 200, 250, 450]));
        assert_ne!(whole, run(5, &[1_000]));
        assert!(whole.0.iter().any(|&r| r != 0));
        assert!(whole.1.iter().all(|&s| s >= 0.0) && whole.1.iter().any(|&s| s > 0.0));
    }
}

#[test]
fn every_preflop_row_of_a_3_handed_solve_is_a_distribution() {
    for game in &three_handed_games()[..2] {
        let mut solver = Solver::new(game, &HandCategories, params(6)).unwrap();
        solver.run(1_000, 1);
        let mut out = [0.0; MAX_ACTIONS];
        for &(_, index) in game.preflop_decisions() {
            let Node::Decision(decision) = game.node(index) else {
                unreachable!()
            };
            let k = decision.actions as usize;
            for class in 0..NUM_CLASSES {
                for average in [true, false] {
                    if average {
                        solver.average_strategy(&decision, class, &mut out[..k]);
                    } else {
                        solver.current_strategy(&decision, class, &mut out[..k]);
                    }
                    assert!(out[..k].iter().all(|&p| (0.0..=1.0).contains(&p)));
                    let sum: f64 = out[..k].iter().sum();
                    assert!((sum - 1.0).abs() < 1e-9, "{decision:?} {class}: {sum}");
                }
            }
        }
    }
}

/// The rake `game` takes at `terminal`, worked out apart from [`Game::payoff`]: on the whole
/// pot at a showdown, and at a fold on the pot less the winner's bet that nobody called.
fn rake_at(game: &Game, terminal: &Terminal) -> f64 {
    if !terminal.raked {
        return 0.0;
    }
    let put_in = &terminal.put_in[..game.seats()];
    let pot: u32 = put_in.iter().sum();
    let uncalled = match terminal.kind {
        TerminalKind::Fold { winner } => {
            let winner = winner as usize;
            let most = (0..put_in.len())
                .filter(|&s| s != winner)
                .map(|s| put_in[s])
                .max()
                .unwrap();
            put_in[winner].saturating_sub(most)
        }
        TerminalKind::Showdown => 0,
    };
    rake_on(f64::from(pot - uncalled), &game.config().rake)
}

/// What a fixed deal is worth when every seat plays its current strategy, walked exactly.
#[derive(Debug, Default)]
struct Exact {
    /// Each seat's expected payoff.
    values: [f64; MAX_SEATS],
    /// The expected rake.
    rake: f64,
    /// The probability of a showdown of three or more players, before the flop and after it.
    multiway_all_in: f64,
    multiway_showdown: f64,
}

/// Adds to `out` what the end of the hand below `node` is worth, reached with probability
/// `reach`, on `line` after the flop: every action of every decision followed, weighted by
/// its actor's current strategy for its class or bucket in `deal`.
fn exact(
    solver: &Solver,
    node: u32,
    line: Option<&Line>,
    deal: &Deal,
    reach: f64,
    out: &mut Exact,
) {
    let game = solver.game();
    let end = |terminal: &Terminal, out: &mut Exact| {
        for (seat, value) in out.values[..game.seats()].iter_mut().enumerate() {
            *value += reach * game.payoff(terminal, seat, &deal.ranks);
        }
        out.rake += reach * rake_at(game, terminal);
        let multiway =
            terminal.kind == TerminalKind::Showdown && terminal.in_hand.count_ones() >= 3;
        if multiway && line.is_none() {
            out.multiway_all_in += reach;
        } else if multiway {
            out.multiway_showdown += reach;
        }
    };
    match game.node(node) {
        Node::Terminal { index } => end(game.terminal(index), out),
        Node::PostflopTerminal { index } => {
            end(&line.unwrap().terminal(game.postflop_terminal(index)), out);
        }
        Node::Chance { child } => exact(solver, child, line, deal, reach, out),
        Node::Flop { line, child } => exact(solver, child, Some(game.line(line)), deal, reach, out),
        Node::Decision(decision) => {
            let actor = line.map_or(decision.actor, |line| line.seat(decision.actor)) as usize;
            let k = decision.actions as usize;
            let mut strategy = [0.0; MAX_ACTIONS];
            solver.current_strategy(&decision, deal.row(&decision, actor), &mut strategy[..k]);
            for (a, &child) in game.children(&decision).iter().enumerate() {
                if strategy[a] > 0.0 {
                    exact(solver, child, line, deal, reach * strategy[a], out);
                }
            }
        }
    }
}

#[test]
fn a_solved_3_handed_game_conserves_chips_under_play() {
    // After a short solve, each of 200 fixed deals walked exactly at every seat's current
    // strategy: the seats' expected payoffs sum to 0 without rake, and to minus the expected
    // rake with it, and 3-way showdowns are reached.
    for game in three_handed_games() {
        let mut solver = Solver::new(&game, &HandCategories, params(8)).unwrap();
        solver.run(2_000, 1);
        let mut rng = ChaCha8Rng::seed_from_u64(21);
        let (mut all_in, mut showdown) = (0.0, 0.0);
        for _ in 0..200 {
            let deal = Deal::draw(&mut rng, 3, Some(&HandCategories));
            let mut out = Exact::default();
            exact(&solver, Game::ROOT, None, &deal, 1.0, &mut out);
            let sum: f64 = out.values.iter().sum();
            assert!((sum + out.rake).abs() < 1e-9, "{out:?}");
            if game.config().rake.percent == 0.0 {
                assert_eq!(out.rake, 0.0);
            }
            all_in += out.multiway_all_in;
            showdown += out.multiway_showdown;
        }
        if game.config().stack == 1_000 {
            assert!(all_in > 0.0, "no 3-way all-in is reached");
        } else {
            assert!(showdown > 0.0, "no 3-way showdown is reached");
        }
    }
}

#[test]
fn a_3_handed_regret_pass_is_an_unbiased_estimate_of_its_seats_value() {
    // The regret pass of each seat follows all of its own actions and samples the other two
    // seats' current strategies, so over many draws its mean is the seat's exact value. On
    // fixed deals with seeded draws, each seat's mean is within 4 standard errors of it.
    let (mut checks, mut varied) = (0, 0);
    for game in &three_handed_games()[..2] {
        let mut solver = Solver::new(game, &HandCategories, params(9)).unwrap();
        solver.run(1_000, 1);
        let mut deals = ChaCha8Rng::seed_from_u64(31);
        for _ in 0..3 {
            let deal = Deal::draw(&mut deals, 3, Some(&HandCategories));
            let mut out = Exact::default();
            exact(&solver, Game::ROOT, None, &deal, 1.0, &mut out);
            let draws = 10_000;
            let mut pending = Pending::new();
            for (seat, &expected) in out.values[..3].iter().enumerate() {
                let mut rng = ChaCha8Rng::seed_from_u64(41 + seat as u64);
                let values: Vec<f64> = (0..draws)
                    .map(|_| {
                        let value = solver.regret_walk(
                            Game::ROOT,
                            seat,
                            None,
                            &deal,
                            &mut rng,
                            &mut pending,
                        );
                        pending.clear();
                        value
                    })
                    .collect();
                let mean = values.iter().sum::<f64>() / draws as f64;
                let variance =
                    values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (draws - 1) as f64;
                let error = (variance / draws as f64).sqrt();
                assert!(
                    (mean - expected).abs() <= 4.0 * error + 1e-9,
                    "seat {seat}: mean {mean}, exact {expected}, standard error {error}"
                );
                checks += 1;
                if error > 0.0 {
                    varied += 1;
                }
            }
        }
    }
    // Where the other seats' strategies are pure on a deal, every draw is the exact value; the
    // check has teeth only where they vary, which is most of the time.
    assert!(varied * 3 >= checks * 2, "{varied} of {checks} vary");
}

/// FNV-1a hashes of a solver's regrets and strategy sums, as the golden tests record them.
fn hashes(solver: &Solver) -> (u64, u64) {
    let regrets = solver
        .regrets()
        .iter()
        .fold(FNV_OFFSET, |hash, r| fnv1a(hash, &r.to_le_bytes()));
    let sums = solver.strategy_sums().iter().fold(FNV_OFFSET, |hash, s| {
        fnv1a(hash, &s.to_bits().to_le_bytes())
    });
    (regrets, sums)
}

#[test]
fn a_4_handed_solve_is_the_one_before_bucket_lookups_were_lazy_bit_for_bit() {
    // The hashes were recorded on `main` at 60a1898, where a regret pass's deal looked up
    // every seat's bucket on every street before the walk (#125), from the same run.
    let game = Game::new(&four_handed(), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    let mut solver = Solver::new(&game, &HandCategories, params(2)).unwrap();
    solver.run(3_000, 1);
    let (regrets, sums) = hashes(&solver);
    assert_eq!(
        (regrets, sums),
        (0xa811_4944_233c_addc, 0x739b_c07c_d049_5c22),
        "{regrets:#018x} {sums:#018x}"
    );
}

/// Config A at its 8 seats, on hand categories: about 0.6 GB.
fn eight_handed() -> Game {
    Game::new(&load("a"), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap()
}

#[test]
#[ignore = "slow"]
fn an_8_handed_solve_is_the_one_before_bucket_lookups_were_lazy_bit_for_bit() {
    // As the 4-handed test, at config A's 8 seats, where most seats fold before the flop and
    // most of a deal's buckets go unread. Recorded on `main` at 60a1898.
    let game = eight_handed();
    let params = SolveParams {
        strategy_interval: 1_000,
        ..params(12)
    };
    let mut solver = Solver::new(&game, &HandCategories, params).unwrap();
    solver.run(20_000, 1);
    let (regrets, sums) = hashes(&solver);
    assert_eq!(
        (regrets, sums),
        (0xe7c7_dc49_e2de_319c, 0xa494_16b0_8c2c_edd0),
        "{regrets:#018x} {sums:#018x}"
    );
}

/// How many of a deal's `3 × seats` buckets the regret passes of `iterations` iterations read,
/// each pass on its own deal from a generator of seed `seed`, on `solver`'s state as it stands:
/// the passes set their regrets aside and never add them. Returns a histogram of the buckets a
/// pass read, and the passes that read each street, by seat and street.
fn bucket_reads(solver: &Solver, iterations: u64, seed: u64) -> (Vec<u64>, [[u64; 3]; MAX_SEATS]) {
    let seats = solver.game().seats();
    let mut histogram = vec![0u64; 3 * seats + 1];
    let mut by_street = [[0u64; 3]; MAX_SEATS];
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let mut pending = Pending::new();
    for _ in 0..iterations {
        for seat in 0..seats {
            let deal = Deal::draw(&mut rng, seats, Some(solver.abstraction()));
            BUCKET_READS.with(|reads| reads.set(0));
            solver.regret_walk(Game::ROOT, seat, None, &deal, &mut rng, &mut pending);
            pending.clear();
            let reads = BUCKET_READS.with(|reads| reads.get());
            histogram[reads.count_ones() as usize] += 1;
            for (s, counts) in by_street.iter_mut().enumerate() {
                for (street, count) in counts.iter_mut().enumerate() {
                    *count += u64::from(reads >> (3 * s + street) & 1);
                }
            }
        }
    }
    (histogram, by_street)
}

#[test]
#[ignore = "slow"]
fn count_the_buckets_an_8_handed_regret_pass_reads() {
    // The count #125 asks for before any change: of the 24 buckets a regret pass's deal looks
    // up at 8 seats, how many the walk reads. On M6's bucket files when `buckets/` at the
    // workspace's root holds them, else on hand categories; counted over 10,000 iterations, 8
    // passes each, at several points of a solve warmed up on every thread the machine has,
    // since strategies near the uniform start fold less and so read more.
    //
    // cargo test --release -p pk-preflop count_the_buckets -- --ignored --nocapture
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../buckets");
    let files = crate::BucketFiles::open(&dir).ok();
    let (abstraction, name): (&dyn CardAbstraction, &str) = match &files {
        Some(files) => (files, "M6's bucket files"),
        None => (&HandCategories, "hand categories"),
    };
    let buckets = Street::ALL.map(|street| abstraction.buckets(street));
    let game = Game::new(&load("a"), buckets, 10_000_000_000).unwrap();
    let params = SolveParams {
        strategy_interval: 10_000,
        ..SolveParams::default()
    };
    let mut solver = Solver::new(&game, abstraction, params).unwrap();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!("config A, 8 seats, on {name}; warm-up on {threads} threads");
    let passes = 10_000 * 8;
    for warmed in [0, 200_000, 2_000_000] {
        solver.run(warmed - solver.iterations(), threads);
        let (histogram, by_street) = bucket_reads(&solver, 10_000, 99);
        let total: u64 = (histogram.iter().enumerate())
            .map(|(reads, &n)| reads as u64 * n)
            .sum();
        let mean = total as f64 / passes as f64;
        println!(
            "after {warmed} iterations: {mean:.2} of 24 buckets read a pass, {:.1}% unread",
            100.0 * (1.0 - mean / 24.0)
        );
        println!("  histogram, buckets read: passes");
        for (reads, &n) in histogram.iter().enumerate().filter(|&(_, &n)| n > 0) {
            println!(
                "    {reads:2}: {n:6} ({:.1}%)",
                100.0 * n as f64 / passes as f64
            );
        }
        for (street, label) in ["flop", "turn", "river"].iter().enumerate() {
            let reads: Vec<String> = (0..8)
                .map(|seat| {
                    format!(
                        "{:.1}%",
                        100.0 * by_street[seat][street] as f64 / passes as f64
                    )
                })
                .collect();
            println!("  {label} read, seat 0 to 7: {}", reads.join(", "));
        }
        assert_eq!(histogram.iter().sum::<u64>(), passes);
    }
}

#[test]
fn a_regret_pass_looks_up_the_buckets_it_reads_and_no_others() {
    // On a 4-handed solve 2,000 iterations in, each regret pass calls the abstraction once for
    // each bucket the walk reads, and the deal has looked up just those.
    let game = Game::new(&four_handed(), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    let counting = Counting {
        inner: &HandCategories,
        lookups: Default::default(),
    };
    let mut solver = Solver::new(&game, &counting, params(2)).unwrap();
    solver.run(2_000, 1);
    // Counted with the abstraction in the way, the solve is the one without it.
    let mut plain = Solver::new(&game, &HandCategories, params(2)).unwrap();
    plain.run(2_000, 1);
    assert_eq!(hashes(&solver), hashes(&plain));
    let mut rng = ChaCha8Rng::seed_from_u64(17);
    let mut pending = Pending::new();
    let (mut total, mut unread) = (0, 0);
    for _ in 0..2_000 {
        for seat in 0..4 {
            let deal = Deal::draw(&mut rng, 4, Some(&counting));
            let before = counting.lookups.load(Ordering::Relaxed);
            BUCKET_READS.with(|reads| reads.set(0));
            solver.regret_walk(Game::ROOT, seat, None, &deal, &mut rng, &mut pending);
            pending.clear();
            let reads = BUCKET_READS.with(|reads| reads.get());
            let looked_up = counting.lookups.load(Ordering::Relaxed) - before;
            assert_eq!(looked_up, u64::from(reads.count_ones()));
            assert_eq!(deal.looked_up.get(), reads);
            total += looked_up;
            unread += 12 - looked_up;
        }
    }
    // The walks reach the streets: most passes read a bucket, and some go unread.
    assert!(total > 0 && unread > 0, "{total} read, {unread} not");
}

/// The value and the regrets set aside of regret passes on `solver` as it stands, which they
/// do not change: pass `i` is seat `i mod seats`'s, on a generator of seed 23 set to stream
/// `i`. With `eager`, each deal looks up every bucket before its walk, as `Deal::draw` did
/// before the lookups were lazy, on one thread; without, the passes are taken from a counter
/// by `threads` threads, each walk looking its buckets up as it reads them.
fn passes(
    solver: &Solver,
    count: u64,
    eager: bool,
    threads: usize,
) -> Vec<(u64, Vec<(usize, u64)>)> {
    let seats = solver.game().seats();
    let pass = |i: u64, pending: &mut Pending| {
        let mut rng = ChaCha8Rng::seed_from_u64(23);
        rng.set_stream(i);
        let deal = Deal::draw(&mut rng, seats, Some(solver.abstraction()));
        if eager {
            deal.look_up_every_bucket();
        }
        let seat = (i % seats as u64) as usize;
        let value = solver.regret_walk(Game::ROOT, seat, None, &deal, &mut rng, pending);
        let found = pending
            .drain(..)
            .map(|(entry, r)| (entry, r.to_bits()))
            .collect();
        (value.to_bits(), found)
    };
    let next = AtomicU64::new(0);
    let out = std::sync::Mutex::new(vec![None; count as usize]);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut pending = Pending::new();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    let found = pass(i, &mut pending);
                    out.lock().unwrap()[i as usize] = Some(found);
                }
            });
        }
    });
    out.into_inner()
        .unwrap()
        .into_iter()
        .map(Option::unwrap)
        .collect()
}

#[test]
fn lazy_lookups_on_threads_give_the_passes_of_eager_ones() {
    // A solve on several threads is not the same twice (DECISIONS P107), so the threads are
    // checked on a solver whose state does not move: every regret pass, its value and every
    // regret it sets aside, is the same bit for bit with lazy lookups on 4 threads as with
    // eager ones on 1.
    let game = Game::new(&four_handed(), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    let mut solver = Solver::new(&game, &HandCategories, params(3)).unwrap();
    solver.run(2_000, 1);
    let eager = passes(&solver, 20_000, true, 1);
    assert_eq!(passes(&solver, 20_000, false, 4), eager);
    assert!(eager.iter().any(|(_, found)| !found.is_empty()));
}

#[test]
#[ignore = "slow"]
fn lazy_lookups_on_threads_give_the_passes_of_eager_ones_at_8_seats() {
    let game = eight_handed();
    let params = SolveParams {
        strategy_interval: 1_000,
        ..params(14)
    };
    let mut solver = Solver::new(&game, &HandCategories, params).unwrap();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().max(2));
    solver.run(50_000, threads);
    let eager = passes(&solver, 100_000, true, 1);
    assert_eq!(passes(&solver, 100_000, false, threads), eager);
}
