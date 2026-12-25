use pk_core::{Card, CardSet, evaluate};
use pk_game::{Position, PreflopTree};

use super::*;

fn load(name: &str) -> GameConfig {
    let path = format!("{}/../../configs/{name}.toml", env!("CARGO_MANIFEST_DIR"));
    GameConfig::load(&path).unwrap_or_else(|err| panic!("{path} should load: {err}"))
}

fn heads_up() -> Game {
    Game::new(&load("hu"), [200, 200, 200], Game::DEFAULT_MAX_MEMORY).unwrap()
}

/// The game node of a preflop path.
fn at(game: &Game, path: &str) -> u32 {
    let index = game.preflop_tree().find(path).unwrap();
    // Preflop decisions are listed with their tree index; terminals are found by walking.
    if let Some(&(_, at)) = game.preflop_decisions().iter().find(|(i, _)| *i == index) {
        return at;
    }
    let (parent, slot) = parent_of(game.preflop_tree(), index);
    let at = game
        .preflop_decisions()
        .iter()
        .find(|(i, _)| *i == parent)
        .unwrap()
        .1;
    let Node::Decision(decision) = game.node(at) else {
        unreachable!()
    };
    game.children(&decision)[slot]
}

fn parent_of(tree: &PreflopTree, index: u32) -> (u32, usize) {
    for (parent, node) in tree.nodes().iter().enumerate() {
        if let Some(slot) = node.children().iter().position(|&c| c == index) {
            return (parent as u32, slot);
        }
    }
    panic!("node {index} has no parent");
}

fn decision(game: &Game, index: u32) -> Decision {
    match game.node(index) {
        Node::Decision(decision) => decision,
        node => panic!("node {index} is not a decision: {node:?}"),
    }
}

fn cards(text: &str) -> CardSet {
    text.as_bytes()
        .chunks(2)
        .map(|pair| std::str::from_utf8(pair).unwrap().parse::<Card>().unwrap())
        .fold(CardSet::EMPTY, |set, card| {
            CardSet::from_bits(set.bits() | CardSet::single(card).bits())
        })
}

#[test]
fn the_heads_up_game_is_the_preflop_tree_with_a_postflop_tree_under_each_flop() {
    let game = heads_up();
    let size = *game.size();
    // 10 preflop decisions; 9 folds and 2 all-ins; 7 flops, each a chance node and a postflop
    // tree of the abstract sizing, 7 distinct trees.
    assert_eq!(size.preflop.player, 10);
    assert_eq!(size.trees, 7);
    assert_eq!(size.nodes, game.nodes().len() as u64);
    assert_eq!(size.nodes, 3_691);
    let terminals = game
        .nodes()
        .iter()
        .filter(|n| matches!(n, Node::Terminal { .. }))
        .count();
    assert_eq!(terminals as u64, size.terminals);
    assert_eq!(game.terminals().len() as u64, size.terminals);
    // The flop's chance node stands where the preflop line ended, and the BB, seat 0, acts first
    // after it, on the flop.
    let flop = at(&game, "BTN r2.5, BB c");
    let Node::Chance { child } = game.node(flop) else {
        panic!("a flop is dealt by a chance node");
    };
    let first = decision(&game, child);
    assert_eq!((first.round, first.actor), (Round::Flop, 0));
    assert_eq!(first.strategy, NO_STRATEGY);
    assert_eq!(game.rows(&first), 200);
    assert_eq!(game.preflop_tree().positions()[0], Position::Bb);
    // The root is the button's first decision, with a row for each class.
    let root = decision(&game, Game::ROOT);
    assert_eq!(
        (root.round, root.actor, root.actions),
        (Round::Preflop, 1, 3)
    );
    assert_eq!(game.rows(&root), 169);
    assert_eq!((root.regrets, root.strategy), (0, 0));
}

#[test]
fn rows_are_laid_out_in_preorder_with_no_gap_or_overlap() {
    for game in [
        heads_up(),
        Game::new(&load("hu"), [3, 7, 11], Game::DEFAULT_MAX_MEMORY).unwrap(),
    ] {
        let (mut regrets, mut strategy) = (0, 0);
        for node in game.nodes() {
            let Node::Decision(decision) = node else {
                continue;
            };
            let width = (game.rows(decision) * decision.actions as usize) as u64;
            assert_eq!(decision.regrets, regrets);
            regrets += width;
            if decision.round == Round::Preflop {
                assert_eq!(decision.strategy, strategy);
                strategy += width;
            } else {
                assert_eq!(decision.strategy, NO_STRATEGY);
            }
            // Children come after their parent, as pre-order has them.
            for &child in game.children(decision) {
                assert!(child as usize > 0 && (child as usize) < game.nodes().len());
            }
        }
        assert_eq!(regrets, game.regrets_len());
        assert_eq!(strategy, game.strategy_len());
    }
    // A postflop row is as wide as its street's buckets.
    let game = Game::new(&load("hu"), [3, 7, 11], Game::DEFAULT_MAX_MEMORY).unwrap();
    for node in game.nodes() {
        if let Node::Decision(decision) = node {
            let rows = match decision.round {
                Round::Preflop => 169,
                Round::Flop => 3,
                Round::Turn => 7,
                Round::River => 11,
            };
            assert_eq!(game.rows(decision), rows);
        }
    }
}

#[test]
fn the_estimate_is_what_the_game_holds() {
    let game = heads_up();
    let size = *game.size();
    assert_eq!(size.children, game.children.len() as u64);
    // Every node is reached exactly once from the root.
    let mut seen = vec![0u32; game.nodes().len()];
    let mut stack = vec![Game::ROOT];
    while let Some(index) = stack.pop() {
        seen[index as usize] += 1;
        match game.node(index) {
            Node::Decision(decision) => stack.extend(game.children(&decision)),
            Node::Chance { child } => stack.push(child),
            Node::Terminal { .. } => {}
        }
    }
    assert!(seen.iter().all(|&n| n == 1));
    let memory = game.memory();
    assert_eq!(memory.regrets, game.regrets_len() * 4);
    assert_eq!(memory.strategy, game.strategy_len() * 8);
    assert_eq!(
        memory.nodes,
        (game.nodes.len() * std::mem::size_of::<Node>()
            + game.children.len() * 4
            + game.terminals.len() * std::mem::size_of::<Terminal>()) as u64
    );
    // Heads-up the game is small: 652,163 regrets and 4,563 strategy sums, under 3 MB.
    assert_eq!((size.regrets, size.strategy), (652_163, 4_563));
    assert!(memory.total() < 3_000_000);
}

#[test]
fn a_game_over_the_memory_limit_is_refused_before_it_is_built() {
    let error = Game::new(&load("hu"), [200, 200, 200], 1_000_000).unwrap_err();
    assert!(matches!(
        error,
        GameError::TooLarge {
            limit: 1_000_000,
            ..
        }
    ));
    assert!(
        error.to_string().contains("more than the limit of 1.0 MB"),
        "{error}"
    );
}

#[test]
fn every_terminal_pays_minus_the_rake_over_all_seats() {
    for (name, buckets) in [("hu", [4, 4, 4])] {
        let game = Game::new(&load(name), buckets, Game::DEFAULT_MAX_MEMORY).unwrap();
        let seats = game.seats();
        // Every pattern of who wins, ties included.
        for pattern in 0..3usize.pow(seats as u32) {
            let ranks: Vec<HandRank> = (0..seats)
                .map(|s| {
                    let strength = (pattern / 3usize.pow(s as u32)) % 3;
                    evaluate(cards(["2c3d4h6s8c", "AsAh2c3d7h", "AsAhAd3c7h"][strength]))
                })
                .collect();
            for terminal in game.terminals() {
                let sum: f64 = (0..seats).map(|s| game.payoff(terminal, s, &ranks)).sum();
                let pot: Chips = terminal.put_in.iter().sum();
                let rake = if terminal.raked {
                    rake_on(f64::from(pot), &game.config().rake)
                } else {
                    0.0
                };
                // A fold's uncalled chips are not raked, so the rake can be less.
                assert!(sum <= 1e-9 && sum >= -rake - 1e-9, "{terminal:?}: {sum}");
                if terminal.kind == TerminalKind::Showdown {
                    assert!((sum + rake).abs() < 1e-9, "{terminal:?}: {sum}");
                }
            }
        }
    }
}

#[test]
fn payoffs_by_hand() {
    let config = load("a");
    let tree = PreflopTree::build(&config, PreflopTree::DEFAULT_MAX_NODES).unwrap();
    // Build only the payoff's inputs: a game of config A is far too large to hold.
    let game = Game {
        config: config.clone(),
        preflop: tree,
        nodes: Vec::new(),
        children: Vec::new(),
        terminals: Vec::new(),
        preflop_decisions: Vec::new(),
        size: Game::new(&load("hu"), [1, 1, 1], Game::DEFAULT_MAX_MEMORY)
            .unwrap()
            .size,
    };
    let terminal = |kind, raked, in_hand, put_in: &[Chips]| {
        let mut chips = [0; MAX_SEATS];
        chips[..put_in.len()].copy_from_slice(put_in);
        Terminal {
            kind,
            raked,
            in_hand,
            put_in: chips,
        }
    };
    let ranks = vec![evaluate(cards("2c3d4h6s8c")); 8];
    // The button opens to 2.5bb and both blinds fold: it wins their 1.5bb; its 1.5bb nobody
    // called comes back, and nothing is raked before the flop.
    let steal = terminal(
        TerminalKind::Fold { winner: 7 },
        false,
        1 << 7,
        &[50, 100, 0, 0, 0, 0, 0, 250],
    );
    assert_eq!(game.payoff(&steal, 7, &ranks), 150.0);
    assert_eq!(game.payoff(&steal, 0, &ranks), -50.0);
    assert_eq!(game.payoff(&steal, 1, &ranks), -100.0);
    // A 5.5bb pot after the flop, won when the BB folds to a 4.1bb bet: 5% of the 5.5bb
    // called is raked, and the bet comes back.
    let fold = terminal(
        TerminalKind::Fold { winner: 7 },
        true,
        1 << 7,
        &[50, 250, 0, 0, 0, 0, 0, 660],
    );
    assert!((game.payoff(&fold, 7, &ranks) - (550.0 - 27.5 - 250.0)).abs() < 1e-9);
    // Three players see a 5bb-a-head showdown with the SB folded: two tie for the best hand
    // and split the pot after 5% rake, 15.5bb less 0.775bb.
    let mut ranks = vec![evaluate(cards("2c3d4h6s8c")); 8];
    ranks[1] = evaluate(cards("AsAh2c3d7h"));
    ranks[7] = evaluate(cards("AdAc2c3d7h"));
    let showdown = terminal(
        TerminalKind::Showdown,
        true,
        (1 << 1) | (1 << 6) | (1 << 7),
        &[50, 500, 0, 0, 0, 0, 500, 500],
    );
    let share = (1550.0 - 77.5) / 2.0;
    assert!((game.payoff(&showdown, 1, &ranks) - (share - 500.0)).abs() < 1e-9);
    assert!((game.payoff(&showdown, 7, &ranks) - (share - 500.0)).abs() < 1e-9);
    assert_eq!(game.payoff(&showdown, 6, &ranks), -500.0);
    assert_eq!(game.payoff(&showdown, 0, &ranks), -50.0);
    // A rake cap binds: 6bb.
    let big = terminal(
        TerminalKind::Showdown,
        true,
        0b11,
        &[10_000, 10_000, 0, 0, 0, 0, 0, 0],
    );
    let mut ranks = vec![evaluate(cards("2c3d4h6s8c")); 8];
    ranks[0] = evaluate(cards("AsAhAd3c7h"));
    assert_eq!(game.payoff(&big, 0, &ranks), 10_000.0 - 600.0);
}

#[test]
fn the_8_handed_games_are_counted_without_being_built() {
    // With the cap of 3 preflop raises (DECISIONS D28), config A at 200 buckets a street needs
    // about 69 GB and config C about 13 GB, both past the local limit. At M7's 4 raises, the
    // estimates its gate extrapolates from (#65), they needed about 187 GB and 15 GB.
    let a = GameSize::of(&load("a"), [200, 200, 200]).unwrap();
    assert_eq!(a.nodes, 98_130_909);
    assert_eq!(a.regrets, 16_044_189_781);
    assert_eq!(a.trees, 531);
    let error = Game::new(&load("c"), [200, 200, 200], Game::DEFAULT_MAX_MEMORY).unwrap_err();
    assert!(matches!(error, GameError::TooLarge { .. }), "{error}");
}

#[test]
fn without_no_flop_no_drop_a_fold_before_the_flop_is_raked() {
    let mut config = load("hu");
    config.rake.percent = 5.0;
    config.rake.cap = 600;
    let ranks = vec![evaluate(cards("2c3d4h6s8c")); 2];
    for (no_flop_no_drop, big_blind) in [(true, 50.0), (false, 45.0)] {
        config.rake.no_flop_no_drop = no_flop_no_drop;
        let game = Game::new(&config, [1, 1, 1], Game::DEFAULT_MAX_MEMORY).unwrap();
        // The button folds its 0.5bb: the big blind wins it, and its own 0.5bb nobody called
        // comes back. Raked, 5% of the 1bb called goes.
        let Node::Terminal { index } = game.node(at(&game, "BTN f")) else {
            panic!("a fold ends the hand");
        };
        let terminal = game.terminal(index);
        assert_eq!(terminal.raked, !no_flop_no_drop);
        assert!((game.payoff(terminal, 0, &ranks) - big_blind).abs() < 1e-9);
        assert_eq!(game.payoff(terminal, 1, &ranks), -50.0);
    }
}
