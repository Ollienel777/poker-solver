//! The preflop solver against an exact answer: heads-up push or fold at 10bb.
//!
//! A heads-up 10bb game with no rake, no limps and an all-in threshold so low that every raise
//! goes all-in is push or fold: the button folds or moves in, and the big blind folds or calls,
//! with no decision after. Its equilibrium is computed here independently of the solver: an
//! exact table of all-in equities between the 169 hand classes, counted over every board, and
//! the matrix game it defines, solved by `pk_cfr`'s tabular CFR. The solver's strategy must be
//! exploitable by less than 2 mbb a hand in that game, a bound set before the test was run.
//!
//! On 2026-12-02, on 16 threads: the equity table in 69 s, the oracle 2e-6 chips a hand from
//! the equilibrium after 2,000 iterations, and the solver 0.068 chips (0.68 mbb) after 10
//! million iterations, 0.026 after 30 million and 0.0085 after 100 million, the button moving
//! in with 57.9% of hands and the big blind calling with 37.4%.

use std::collections::HashMap;

use rayon::prelude::*;

use pk_cfr::{
    Cfr, Dcfr, Game as TabularGame, Node as TabularNode, Profile, Schedule, exploitability,
};
use pk_core::{CardSet, Combo, HandClass, NUM_CARDS, NUM_CLASSES, canonical, evaluate};
use pk_game::GameConfig;
use pk_preflop::{Game, HandCategories, Node, SolveParams, Solver};

/// The stack, 10bb, in chips.
const STACK: f64 = 1000.0;

/// The bound on the solver's exploitability: 2 mbb a hand, in chips (1bb = 100 chips).
const BOUND: f64 = 0.2;

fn push_fold_config() -> GameConfig {
    let path = format!("{}/../../configs/hu.toml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    let text = text
        .replacen("stack_bb = 100.0", "stack_bb = 10.0", 1)
        .replacen("limps = \"blinds\"", "limps = \"none\"", 1)
        .replacen("allin_threshold = 0.40", "allin_threshold = 0.01", 1);
    GameConfig::from_toml(&text).unwrap()
}

/// For each ordered pair of classes, the boards on which a hand of the first class beats or
/// ties a hand of the second, over every pair of hands that share no card and every board that
/// shares a card with neither: `2 × wins + ties`, and the number of such (pair, board) deals.
struct Equities {
    wins: Vec<u64>,
    deals: Vec<u64>,
}

impl Equities {
    /// Counts every board up to suit relabelling, weighted by how many boards relabel to it.
    /// The classes are the same under any relabelling, so a board's counts stand for its
    /// whole orbit's.
    fn count() -> Equities {
        let mut weights: HashMap<u64, u64> = HashMap::new();
        let bit = |c: usize| 1u64 << c;
        for a in 0..NUM_CARDS {
            for b in a + 1..NUM_CARDS {
                for c in b + 1..NUM_CARDS {
                    for d in c + 1..NUM_CARDS {
                        for e in d + 1..NUM_CARDS {
                            let set =
                                CardSet::from_bits(bit(a) | bit(b) | bit(c) | bit(d) | bit(e));
                            *weights.entry(canonical(set).0.bits()).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(weights.len(), 134_459, "boards up to suit relabelling");
        assert_eq!(weights.values().sum::<u64>(), 2_598_960);
        let boards: Vec<(u64, u64)> = weights.into_iter().collect();
        let size = NUM_CLASSES * NUM_CLASSES;
        boards
            .par_chunks(64)
            .map(|chunk| {
                let mut wins = vec![0u64; size];
                let mut deals = vec![0u64; size];
                let mut hands: Vec<(u64, usize, u32)> = Vec::with_capacity(1081);
                for &(bits, weight) in chunk {
                    let board = CardSet::from_bits(bits);
                    hands.clear();
                    for combo in Combo::all() {
                        if combo.intersects(board) {
                            continue;
                        }
                        let cards = CardSet::from_bits(combo.cards().bits() | bits);
                        let class = HandClass::of(combo).index();
                        hands.push((combo.cards().bits(), class, evaluate(cards).value()));
                    }
                    for (i, &(a_cards, a_class, a_rank)) in hands.iter().enumerate() {
                        for &(b_cards, b_class, b_rank) in &hands[i + 1..] {
                            if a_cards & b_cards != 0 {
                                continue;
                            }
                            let (ab, ba) = (
                                a_class * NUM_CLASSES + b_class,
                                b_class * NUM_CLASSES + a_class,
                            );
                            let (to_a, to_b) = match a_rank.cmp(&b_rank) {
                                std::cmp::Ordering::Greater => (2, 0),
                                std::cmp::Ordering::Less => (0, 2),
                                std::cmp::Ordering::Equal => (1, 1),
                            };
                            wins[ab] += to_a * weight;
                            wins[ba] += to_b * weight;
                            deals[ab] += weight;
                            deals[ba] += weight;
                        }
                    }
                }
                Equities { wins, deals }
            })
            .reduce(
                || Equities {
                    wins: vec![0; size],
                    deals: vec![0; size],
                },
                |mut a, b| {
                    for (x, y) in a.wins.iter_mut().zip(&b.wins) {
                        *x += y;
                    }
                    for (x, y) in a.deals.iter_mut().zip(&b.deals) {
                        *x += y;
                    }
                    a
                },
            )
    }

    /// The first class's equity against the second's.
    fn equity(&self, a: usize, b: usize) -> f64 {
        let at = a * NUM_CLASSES + b;
        self.wins[at] as f64 / (2.0 * self.deals[at] as f64)
    }
}

/// Push or fold as a tabular game. Player 0 is the button, which posts 0.5bb and acts first;
/// player 1 the big blind. Chance deals a pair of classes with the probability that a deal of
/// two hands has them, card removal included.
struct PushFold {
    /// The class pairs with their probabilities.
    pairs: Vec<(usize, usize, f64)>,
    equities: Vec<f64>,
}

#[derive(Debug, Clone)]
enum State {
    Root,
    /// The button to act with classes `(button, big blind)`.
    Dealt(usize, usize),
    /// The big blind to act, facing the button's all-in.
    Pushed(usize, usize),
    End(f64),
}

impl TabularGame for PushFold {
    type State = State;
    /// (player, class).
    type InfoSet = (u8, u8);

    fn num_players(&self) -> usize {
        2
    }

    fn root(&self) -> State {
        State::Root
    }

    fn node(&self, state: &State) -> TabularNode<(u8, u8)> {
        match *state {
            State::Root => TabularNode::Chance {
                probabilities: self.pairs.iter().map(|p| p.2).collect(),
            },
            State::Dealt(button, _) => TabularNode::Player {
                player: 0,
                info_set: (0, button as u8),
                num_actions: 2,
            },
            State::Pushed(_, big_blind) => TabularNode::Player {
                player: 1,
                info_set: (1, big_blind as u8),
                num_actions: 2,
            },
            State::End(button) => TabularNode::Terminal {
                utilities: vec![button, -button],
            },
        }
    }

    fn next(&self, state: &State, index: usize) -> State {
        match *state {
            State::Root => {
                let (button, big_blind, _) = self.pairs[index];
                State::Dealt(button, big_blind)
            }
            // Fold first, then all-in, as the preflop tree orders them.
            State::Dealt(_, _) if index == 0 => State::End(-50.0),
            State::Dealt(button, big_blind) => State::Pushed(button, big_blind),
            State::Pushed(_, _) if index == 0 => State::End(100.0),
            State::Pushed(button, big_blind) => {
                let equity = self.equities[button * NUM_CLASSES + big_blind];
                State::End(STACK * (2.0 * equity - 1.0))
            }
            State::End(_) => unreachable!("a terminal has no next state"),
        }
    }
}

impl PushFold {
    fn new(equities: &Equities) -> PushFold {
        let total: u64 = equities.deals.iter().sum();
        let mut pairs = Vec::new();
        let mut table = vec![0.0; NUM_CLASSES * NUM_CLASSES];
        for a in 0..NUM_CLASSES {
            for b in 0..NUM_CLASSES {
                let deals = equities.deals[a * NUM_CLASSES + b];
                assert!(deals > 0, "every pair of classes can be dealt");
                pairs.push((a, b, deals as f64 / total as f64));
                table[a * NUM_CLASSES + b] = equities.equity(a, b);
            }
        }
        PushFold {
            pairs,
            equities: table,
        }
    }
}

#[test]
#[ignore = "slow"]
fn the_solver_finds_the_push_or_fold_equilibrium() {
    let start = std::time::Instant::now();
    let equities = Equities::count();
    // Known matchups as a check on the table: AA against KK is about 82%, and the classes'
    // equities against each other sum to 1.
    let (aa, kk) = (
        HandClass::new(12, 12, false).index(),
        HandClass::new(11, 11, false).index(),
    );
    let aa_kk = equities.equity(aa, kk);
    assert!((aa_kk - 0.82).abs() < 0.005, "AA against KK: {aa_kk}");
    for a in 0..NUM_CLASSES {
        for b in 0..NUM_CLASSES {
            assert!((equities.equity(a, b) + equities.equity(b, a) - 1.0).abs() < 1e-12);
        }
    }
    println!("equity table in {:.1?}", start.elapsed());

    // The equilibrium by tabular CFR, solved to well under the bound.
    let oracle = PushFold::new(&equities);
    let mut cfr = Cfr::new(oracle, Schedule::Discounted(Dcfr::default()));
    cfr.run(500, |_| {});
    let equilibrium = cfr.average_strategy();
    let oracle_gap = exploitability(cfr.game(), &equilibrium);
    println!(
        "tabular CFR: {oracle_gap:.6} chips a hand exploitable, at {:.1?}",
        start.elapsed()
    );
    assert!(oracle_gap < BOUND / 20.0, "the oracle itself: {oracle_gap}");

    // The preflop solver on the same game: two decisions, the button's and the big blind's.
    let config = push_fold_config();
    let game = Game::new(&config, [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    assert_eq!(game.size().preflop.player, 2);
    let Node::Decision(button) = game.node(Game::ROOT) else {
        panic!("the root is the button's decision");
    };
    let Node::Decision(big_blind) = game.node(game.children(&button)[1]) else {
        panic!("the all-in leads to the big blind's decision");
    };
    assert_eq!((button.actor, big_blind.actor), (1, 0));
    let params = SolveParams {
        seed: 1,
        discount_every: 1_000_000,
        discount_epochs: 40,
        strategy_interval: 1,
    };
    let mut solver = Solver::new(&game, &HandCategories, params).unwrap();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut profile = Profile::new();
    let mut gap = f64::INFINITY;
    for _ in 0..3 {
        solver.run(10_000_000, threads);
        profile = Profile::new();
        let mut strategy = [0.0; 2];
        for class in 0..NUM_CLASSES {
            solver.average_strategy(&button, class, &mut strategy);
            profile.insert((0, class as u8), strategy.map(|p| p as f32).to_vec());
            solver.average_strategy(&big_blind, class, &mut strategy);
            profile.insert((1, class as u8), strategy.map(|p| p as f32).to_vec());
        }
        gap = exploitability(cfr.game(), &profile);
        println!(
            "{} iterations: {gap:.4} chips a hand exploitable, at {:.1?}",
            solver.iterations(),
            start.elapsed()
        );
    }
    let pushes: f64 = (0..NUM_CLASSES)
        .map(|class| {
            let combos = HandClass::from_index(class).num_combos() as f64;
            combos * f64::from(profile.get(&(0, class as u8)).unwrap()[1])
        })
        .sum::<f64>()
        / 1326.0;
    let calls: f64 = (0..NUM_CLASSES)
        .map(|class| {
            let combos = HandClass::from_index(class).num_combos() as f64;
            combos * f64::from(profile.get(&(1, class as u8)).unwrap()[1])
        })
        .sum::<f64>()
        / 1326.0;
    println!(
        "the button moves in with {:.1}% of hands and the big blind calls with {:.1}%",
        100.0 * pushes,
        100.0 * calls
    );
    assert!(
        gap < BOUND,
        "{gap} chips a hand, against a bound of {BOUND}"
    );
}
