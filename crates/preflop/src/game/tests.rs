use pk_core::{Card, CardSet, evaluate};
use pk_game::{Position, PreflopTree};

use super::*;
use crate::abstraction::{FNV_OFFSET, fnv1a};

fn load(name: &str) -> GameConfig {
    let path = format!("{}/../../configs/{name}.toml", env!("CARGO_MANIFEST_DIR"));
    GameConfig::load(&path).unwrap_or_else(|err| panic!("{path} should load: {err}"))
}

fn heads_up() -> Game {
    Game::new(&load("hu"), [200, 200, 200], Game::DEFAULT_MAX_MEMORY).unwrap()
}

/// Config A at a 4-handed table, SB, BB, CO and BTN: small enough to build, and with preflop
/// lines that share a postflop tree.
pub(crate) fn four_handed() -> GameConfig {
    config_a(4, "100.0")
}

/// Config A at `players` seats and a stack of `stack_bb` big blinds. Configs C and D post a
/// straddle from UTG, so only A and B load at 3 seats.
fn config_a(players: usize, stack_bb: &str) -> GameConfig {
    let path = format!("{}/../../configs/a.toml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap();
    let text = text
        .replacen("players = 8", &format!("players = {players}"), 1)
        .replacen("stack_bb = 100.0", &format!("stack_bb = {stack_bb}"), 1);
    GameConfig::from_toml(&text).unwrap()
}

/// Config A at a 3-handed table, SB, BB and BTN, with 100bb stacks and its rake: 5%, capped at
/// 6bb, no flop no drop. No preflop raise goes all-in, so every 3-way pot is played postflop.
pub(crate) fn three_handed() -> GameConfig {
    config_a(3, "100.0")
}

/// As [`three_handed`] with 10bb stacks: a 3-bet goes all-in, so three players can be all-in
/// before the flop.
pub(crate) fn three_handed_short() -> GameConfig {
    config_a(3, "10.0")
}

/// `config` without rake.
pub(crate) fn rake_free(mut config: GameConfig) -> GameConfig {
    config.rake.percent = 0.0;
    config.rake.cap = 0;
    config
}

/// Two lines of the 4-handed game that reach the same flop: a 2.5bb open called by the BB, the
/// SB folded, from the CO and from the button. Both see a 5.5bb pot with 97.5bb behind.
pub(crate) const CO_OPEN: &str = "CO r2.5, BTN f, SB f, BB c";
pub(crate) const BTN_OPEN: &str = "CO f, BTN r2.5, SB f, BB c";

/// The line and the postflop tree's root of the flop node a preflop path ends at.
pub(crate) fn flop(game: &Game, path: &str) -> (u32, u32) {
    match game.node(at(game, path)) {
        Node::Flop { line, child } => (line, child),
        node => panic!("`{path}` does not end at a flop: {node:?}"),
    }
}

/// The game node of a preflop path.
pub(crate) fn at(game: &Game, path: &str) -> u32 {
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
    // 10 preflop decisions; 9 folds and 2 all-ins; 7 flops, each a flop node and a postflop
    // tree of the abstract sizing, 7 distinct trees: no two flops share one.
    assert_eq!(size.preflop.player, 10);
    assert_eq!((size.lines, size.trees), (7, 7));
    assert_eq!(size.nodes, game.nodes().len() as u64);
    assert_eq!(size.nodes, 3_691);
    let count = |kind: fn(&Node) -> bool| game.nodes().iter().filter(|n| kind(n)).count() as u64;
    assert_eq!(
        count(|n| matches!(n, Node::Terminal { .. })),
        size.terminals
    );
    assert_eq!(
        count(|n| matches!(n, Node::PostflopTerminal { .. })),
        size.postflop_terminals
    );
    assert_eq!(count(|n| matches!(n, Node::Flop { .. })), size.lines);
    assert_eq!(game.terminals().len() as u64, size.terminals);
    assert_eq!(
        game.postflop_terminals().len() as u64,
        size.postflop_terminals
    );
    assert_eq!(game.lines().len() as u64, size.lines);
    // The flop node stands where the preflop line ended, and its tree right after it. The BB,
    // seat 0, is the tree's player 0 and acts first, on the flop; the button is player 1.
    let flop = at(&game, "BTN r2.5, BB c");
    let Node::Flop { line, child } = game.node(flop) else {
        panic!("a flop is dealt by a flop node");
    };
    assert_eq!(child, flop + 1);
    let line = game.line(line);
    assert_eq!((line.players, line.seats), (2, [0, 1, 0, 0, 0, 0, 0, 0, 0]));
    assert_eq!(&line.put_in[..2], &[250, 250]);
    let first = decision(&game, child);
    assert_eq!((first.round, first.actor), (Round::Flop, 0));
    assert_eq!(line.seat(first.actor), 0);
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
        Game::new(&four_handed(), [3, 7, 11], Game::DEFAULT_MAX_MEMORY).unwrap(),
        Game::new(&three_handed(), [3, 7, 11], Game::DEFAULT_MAX_MEMORY).unwrap(),
        Game::new(&three_handed_short(), [3, 7, 11], Game::DEFAULT_MAX_MEMORY).unwrap(),
    ] {
        let (mut regrets, mut strategy) = (0, 0);
        for (index, node) in game.nodes().iter().enumerate() {
            let index = index as u32;
            let decision = match node {
                Node::Decision(decision) => decision,
                // A flop node's tree comes right after it, or, shared, after the flop node of an
                // earlier line.
                Node::Flop { child, .. } => {
                    assert!(*child == index + 1 || *child < index, "{index}: {node:?}");
                    continue;
                }
                Node::Chance { child } => {
                    assert_eq!(*child, index + 1);
                    continue;
                }
                Node::Terminal { .. } | Node::PostflopTerminal { .. } => continue,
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
                assert!(child > index && (child as usize) < game.nodes().len());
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

/// How many times a walk from the root through every action reaches each node, and the root of
/// the postflop tree each node is in, or `None` before the flop.
fn reached(game: &Game) -> (Vec<u32>, Vec<Option<u32>>) {
    let mut seen = vec![0u32; game.nodes().len()];
    let mut tree = vec![None; game.nodes().len()];
    let mut stack = vec![(Game::ROOT, None)];
    while let Some((index, root)) = stack.pop() {
        seen[index as usize] += 1;
        tree[index as usize] = root;
        match game.node(index) {
            Node::Decision(decision) => {
                stack.extend(game.children(&decision).iter().map(|&c| (c, root)));
            }
            Node::Chance { child } => stack.push((child, root)),
            Node::Flop { child, .. } => stack.push((child, Some(child))),
            Node::Terminal { .. } | Node::PostflopTerminal { .. } => {}
        }
    }
    (seen, tree)
}

#[test]
fn the_estimate_is_what_the_game_holds() {
    for game in [
        heads_up(),
        Game::new(&four_handed(), [200, 200, 200], Game::DEFAULT_MAX_MEMORY).unwrap(),
        Game::new(&three_handed(), [200, 200, 200], Game::DEFAULT_MAX_MEMORY).unwrap(),
        Game::new(
            &three_handed_short(),
            [200, 200, 200],
            Game::DEFAULT_MAX_MEMORY,
        )
        .unwrap(),
    ] {
        let size = *game.size();
        assert_eq!(size.nodes, game.nodes.len() as u64);
        assert_eq!(size.children, game.children.len() as u64);
        assert_eq!(size.terminals, game.terminals.len() as u64);
        assert_eq!(
            size.postflop_terminals,
            game.postflop_terminals.len() as u64
        );
        assert_eq!(size.lines, game.lines.len() as u64);
        // Every node is reached from the root: once before the flop, and in a postflop tree
        // once for each line whose flop leads to it.
        let (seen, tree) = reached(&game);
        let mut lines = HashMap::new();
        for node in game.nodes() {
            if let Node::Flop { child, .. } = node {
                *lines.entry(*child).or_insert(0u32) += 1;
            }
        }
        assert_eq!(lines.len(), size.trees);
        for (index, &times) in seen.iter().enumerate() {
            let expected = tree[index].map_or(1, |root| lines[&root]);
            assert_eq!(times, expected, "node {index}");
        }
        let memory = game.memory();
        assert_eq!(memory.regrets, game.regrets_len() * 4);
        assert_eq!(memory.strategy, game.strategy_len() * 8);
        assert_eq!(
            memory.nodes,
            (game.nodes.len() * std::mem::size_of::<Node>()
                + game.children.len() * 4
                + game.terminals.len() * std::mem::size_of::<Terminal>()
                + game.postflop_terminals.len() * std::mem::size_of::<PostflopTerminal>()
                + game.lines.len() * std::mem::size_of::<Line>()) as u64
        );
    }
    // Heads-up the game is small: 652,163 regrets and 4,563 strategy sums, under 3 MB.
    let game = heads_up();
    let size = game.size();
    assert_eq!((size.regrets, size.strategy), (652_163, 4_563));
    assert!(game.memory().total() < 3_000_000);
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

/// Every end of the hand in `game`, in seats: each terminal before the flop, and each end of a
/// postflop tree on each line whose flop leads to it.
fn every_end(game: &Game) -> Vec<Terminal> {
    let mut ends = game.terminals().to_vec();
    let mut stack: Vec<(u32, Option<&Line>)> = vec![(Game::ROOT, None)];
    while let Some((index, line)) = stack.pop() {
        match game.node(index) {
            Node::Decision(decision) => {
                stack.extend(game.children(&decision).iter().map(|&c| (c, line)));
            }
            Node::Chance { child } => stack.push((child, line)),
            Node::Flop { line, child } => stack.push((child, Some(game.line(line)))),
            Node::Terminal { .. } => {}
            Node::PostflopTerminal { index } => {
                ends.push(line.unwrap().terminal(game.postflop_terminal(index)));
            }
        }
    }
    ends
}

#[test]
fn every_terminal_pays_minus_the_rake_over_all_seats() {
    // Heads-up with no rake; 4-handed and 3-handed with config A's, 5% capped at 6bb; and the
    // 3-handed games without rake, where every end sums to exactly 0.
    let configs = [
        load("hu"),
        four_handed(),
        three_handed(),
        three_handed_short(),
        rake_free(three_handed()),
        rake_free(three_handed_short()),
    ];
    for config in configs {
        let rake_free = config.rake.percent == 0.0;
        let game = Game::new(&config, [4, 4, 4], Game::DEFAULT_MAX_MEMORY).unwrap();
        let seats = game.seats();
        let ends = every_end(&game);
        let size = game.size();
        assert!(ends.len() as u64 >= size.terminals + size.postflop_terminals);
        // Every pattern of who wins, ties included.
        for pattern in 0..3usize.pow(seats as u32) {
            let ranks: Vec<HandRank> = (0..seats)
                .map(|s| {
                    let strength = (pattern / 3usize.pow(s as u32)) % 3;
                    evaluate(cards(["2c3d4h6s8c", "AsAh2c3d7h", "AsAhAd3c7h"][strength]))
                })
                .collect();
            for terminal in &ends {
                let sum: f64 = (0..seats).map(|s| game.payoff(terminal, s, &ranks)).sum();
                let put_in = &terminal.put_in[..seats];
                let pot: Chips = put_in.iter().sum();
                // A fold's winner gets back what nobody called, unraked: the part of its bet
                // over the most any other seat put in.
                let uncalled = match terminal.kind {
                    TerminalKind::Fold { winner } => {
                        let winner = winner as usize;
                        let most = (0..seats)
                            .filter(|&s| s != winner)
                            .map(|s| put_in[s])
                            .max()
                            .unwrap();
                        put_in[winner].saturating_sub(most)
                    }
                    TerminalKind::Showdown => 0,
                };
                let rake = if terminal.raked {
                    rake_on(f64::from(pot - uncalled), &game.config().rake)
                } else {
                    0.0
                };
                assert!(
                    (sum + rake).abs() < 1e-9,
                    "{terminal:?}: {sum}, rake {rake}"
                );
                if rake_free {
                    assert_eq!(sum, 0.0, "{terminal:?}");
                }
            }
        }
    }
}

#[test]
fn two_lines_with_the_same_players_pot_and_stack_share_one_postflop_tree() {
    let game = Game::new(&four_handed(), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    let size = game.size();
    assert!(size.trees < size.lines as usize, "{size:?}");
    let (co, root) = flop(&game, CO_OPEN);
    let (button, shared) = flop(&game, BTN_OPEN);
    // Both flop nodes lead to one tree, laid out after the first of them in pre-order, the
    // button's, since the CO's fold comes before its raise: both lines play the same decisions,
    // and so the same rows.
    assert_ne!(co, button);
    assert_eq!(root, shared);
    assert_eq!(root, at(&game, BTN_OPEN) + 1);
    assert!(root < at(&game, CO_OPEN));
    // What is particular to each line: the BB is the tree's player 0 on both, and player 1 is
    // the CO on one and the button on the other. The SB's 0.5bb is dead money on both.
    let (co, button) = (game.line(co), game.line(button));
    assert_eq!((co.players, &co.seats[..2]), (2, &[1, 2][..]));
    assert_eq!((button.players, &button.seats[..2]), (2, &[1, 3][..]));
    assert_eq!(&co.put_in[..4], &[50, 250, 250, 0]);
    assert_eq!(&button.put_in[..4], &[50, 250, 0, 250]);

    // Every end of the shared tree, priced on each line.
    let (seen, tree) = reached(&game);
    let ends: Vec<&PostflopTerminal> = game
        .nodes()
        .iter()
        .enumerate()
        .filter_map(|(i, node)| match node {
            Node::PostflopTerminal { index } if tree[i] == Some(root) => {
                assert!(seen[i] >= 2, "a shared end is reached by both lines");
                Some(game.postflop_terminal(*index))
            }
            _ => None,
        })
        .collect();
    assert!(ends.len() > 10, "{}", ends.len());
    let rake = &game.config().rake;
    let strength = ["2c3d4h6s8c", "AsAh2c3d7h", "AsAhAd3c7h"].map(|c| evaluate(cards(c)));
    for end in ends {
        let (on_co, on_button) = (co.terminal(end), button.terminal(end));
        // Each line's own chips: what its seats put in before the flop, and what their players
        // put in since.
        let (bb, other) = (end.put_in[0], end.put_in[1]);
        assert_eq!(&on_co.put_in[..4], &[50, 250 + bb, 250 + other, 0]);
        assert_eq!(&on_button.put_in[..4], &[50, 250 + bb, 0, 250 + other]);
        // Player 0's bit is the BB's, seat 1, and player 1's the CO's or the button's.
        let seats_in =
            |player_one: u16| ((end.in_hand & 1) << 1) | (((end.in_hand >> 1) & 1) << player_one);
        assert_eq!(on_co.in_hand, seats_in(2));
        assert_eq!(on_button.in_hand, seats_in(3));
        match end.outcome {
            AbstractOutcome::Fold { winner } => {
                let seat = |line: &Line| TerminalKind::Fold {
                    winner: line.seat(winner),
                };
                assert_eq!((on_co.kind, on_button.kind), (seat(co), seat(button)));
            }
            AbstractOutcome::Showdown => {
                assert_eq!(
                    (on_co.kind, on_button.kind),
                    (TerminalKind::Showdown, TerminalKind::Showdown)
                );
            }
        }
        assert!(on_co.raked && on_button.raked);
        let pot = f64::from(550 + bb + other);
        // Every pattern of who wins, ties included: the hands of the BB and of player 1.
        for (first, second) in (0..3).flat_map(|a| (0..3).map(move |b| (a, b))) {
            let weak = strength[0];
            let on_co_ranks = [weak, strength[first], strength[second], weak];
            let on_button_ranks = [weak, strength[first], weak, strength[second]];
            let pays = |terminal: &Terminal, ranks: &[HandRank]| -> Vec<f64> {
                (0..4).map(|s| game.payoff(terminal, s, ranks)).collect()
            };
            let (x, y) = (
                pays(&on_co, &on_co_ranks),
                pays(&on_button, &on_button_ranks),
            );
            // The players still in win or lose the same on either line; the SB loses its 0.5bb
            // on both, and the seat that folded before the flop, having put in nothing, nothing.
            assert_eq!((x[1], x[2]), (y[1], y[3]));
            assert_eq!((x[0], x[3], y[0], y[2]), (-50.0, 0.0, -50.0, 0.0));
            // Chip conservation: the payoffs sum to minus the rake, all of it at a showdown and
            // none of what a fold's winner bet uncalled.
            for (pays, terminal) in [(&x, &on_co), (&y, &on_button)] {
                let sum: f64 = pays.iter().sum();
                let uncalled = match terminal.kind {
                    TerminalKind::Fold { .. } => f64::from(bb.abs_diff(other)),
                    TerminalKind::Showdown => 0.0,
                };
                let taken = rake_on(pot - uncalled, rake);
                assert!((sum + taken).abs() < 1e-9, "{terminal:?}: {pays:?}");
            }
        }
    }
    // By hand: the BB and the CO check the hand down, and the BB's three aces beat the CO's two
    // for the 5.5bb pot less 5% rake, 0.275bb: 5.225bb, its own 2.5bb back and 2.725bb more,
    // which is the CO's 2.5bb and the SB's 0.5bb less the rake.
    let checked_down = PostflopTerminal {
        outcome: AbstractOutcome::Showdown,
        in_hand: 0b11,
        put_in: [0; MAX_SEATS],
    };
    let ranks = [strength[0], strength[2], strength[1], strength[0]];
    let terminal = co.terminal(&checked_down);
    assert_eq!(game.payoff(&terminal, 1, &ranks), 550.0 - 27.5 - 250.0);
    assert_eq!(game.payoff(&terminal, 2, &ranks), -250.0);
}

#[test]
fn payoffs_by_hand() {
    let config = load("a");
    let tree = PreflopTree::build(&config, PreflopTree::DEFAULT_MAX_NODES).unwrap();
    // Build only the payoff's inputs: a game of config A is far too large to build in a test.
    let game = Game {
        config: config.clone(),
        preflop: tree,
        nodes: Vec::new(),
        children: Vec::new(),
        terminals: Vec::new(),
        postflop_terminals: Vec::new(),
        lines: Vec::new(),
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
    // With the cap of 3 preflop raises and the shared postflop trees (DECISIONS D28), config A
    // at 200 buckets a street needs about 4.9 GB, under the local limit, and config B about
    // 17.7 GB, past it. With a tree under every flop they needed about 69 GB and 432 GB.
    let a = GameSize::of(&load("a"), [200, 200, 200]).unwrap();
    assert_eq!((a.lines, a.trees), (99_541, 531));
    assert_eq!(a.nodes, 6_249_290);
    assert_eq!(a.regrets, 1_083_431_381);
    assert_eq!(a.memory().total(), 4_913_454_208);
    assert!(a.memory().total() < Game::DEFAULT_MAX_MEMORY);
    let error = Game::new(&load("b"), [200, 200, 200], Game::DEFAULT_MAX_MEMORY).unwrap_err();
    assert!(matches!(error, GameError::TooLarge { .. }), "{error}");
}

#[test]
fn the_heads_up_game_is_the_one_built_before_trees_were_shared() {
    // No two flops of `configs/hu.toml` share a tree, so its game is laid out as it was with a
    // tree under every flop: walked from the root, with each postflop actor and end turned into
    // seats by the line, every node and every row's place is the same. The hashes below were
    // recorded at adf81ab, the commit before trees were shared, from the same walk of that
    // commit's game, whose flops were chance nodes and whose postflop ends were in seats.
    fn word(hash: &mut u64, value: u64) {
        *hash = fnv1a(*hash, &value.to_le_bytes());
    }
    fn walk(game: &Game, index: u32, line: Option<&Line>, hash: &mut u64) {
        let end = |hash: &mut u64, terminal: &Terminal| {
            word(hash, 2);
            word(
                hash,
                match terminal.kind {
                    TerminalKind::Fold { winner } => u64::from(winner),
                    TerminalKind::Showdown => 255,
                },
            );
            word(hash, u64::from(terminal.raked));
            word(hash, u64::from(terminal.in_hand));
            for &chips in &terminal.put_in[..game.seats()] {
                word(hash, u64::from(chips));
            }
        };
        match game.node(index) {
            Node::Decision(decision) => {
                let actor = line.map_or(decision.actor, |line| line.seat(decision.actor));
                word(hash, 0);
                word(hash, decision.round as u64);
                word(hash, u64::from(actor));
                word(hash, u64::from(decision.actions));
                word(hash, decision.regrets);
                word(hash, decision.strategy);
                for &child in game.children(&decision) {
                    walk(game, child, line, hash);
                }
            }
            Node::Chance { child } => {
                word(hash, 1);
                walk(game, child, line, hash);
            }
            Node::Flop { line, child } => {
                word(hash, 1);
                walk(game, child, Some(game.line(line)), hash);
            }
            Node::Terminal { index } => end(hash, game.terminal(index)),
            Node::PostflopTerminal { index } => {
                end(hash, &line.unwrap().terminal(game.postflop_terminal(index)));
            }
        }
    }
    for (buckets, recorded, regrets) in [
        ([9, 9, 9], 0xca35_9b6b_440f_6a63, 33_705),
        ([3, 7, 11], 0x3131_e8dc_3b5c_f7c9, 34_909),
        ([200, 200, 200], 0x7005_06d0_6f03_7d84, 652_163),
    ] {
        let game = Game::new(&load("hu"), buckets, Game::DEFAULT_MAX_MEMORY).unwrap();
        assert_eq!((game.size().lines, game.size().trees), (7, 7));
        let mut hash = FNV_OFFSET;
        walk(&game, Game::ROOT, None, &mut hash);
        assert_eq!(hash, recorded, "{buckets:?}: {hash:#018x}");
        assert_eq!(game.nodes().len(), 3_691);
        assert_eq!((game.regrets_len(), game.strategy_len()), (regrets, 4_563));
    }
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

#[test]
fn the_3_handed_game_seats_sb_bb_and_the_button() {
    let game = Game::new(&three_handed(), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    assert_eq!(game.seats(), 3);
    assert_eq!(
        game.preflop_tree().positions(),
        &[Position::Sb, Position::Bb, Position::Btn]
    );
    // The button acts first before the flop, then the SB, then the BB.
    let root = decision(&game, Game::ROOT);
    assert_eq!((root.round, root.actor), (Round::Preflop, 2));
    assert_eq!(decision(&game, at(&game, "BTN r2.5")).actor, 0);
    assert_eq!(decision(&game, at(&game, "BTN r2.5, SB c")).actor, 1);
    assert_eq!(decision(&game, at(&game, "BTN f")).actor, 0);
    // Three players see some flops, and only the 3-way game's own trees have three players.
    let size = *game.size();
    assert!(size.preflop.flops[3] > 0, "{size:?}");
    assert_eq!(size.preflop.flops[4..].iter().sum::<usize>(), 0);
    // A limped-in 3-way pot after the button's open: all three see the flop with 2.5bb each,
    // and after it the SB, seat 0, is the tree's player 0 and acts first, then the BB, then the
    // button.
    let (line, child) = flop(&game, "BTN r2.5, SB c, BB c");
    let line = game.line(line);
    assert_eq!((line.players, &line.seats[..3]), (3, &[0, 1, 2][..]));
    assert_eq!(&line.put_in[..3], &[250, 250, 250]);
    assert_eq!(line.put_in[3..], [0; MAX_SEATS - 3]);
    let first = decision(&game, child);
    assert_eq!((first.round, first.actor), (Round::Flop, 0));
    assert_eq!(line.seat(first.actor), 0);
    // The BB folds and the SB and the button see the flop: the SB is player 0 and the button
    // player 1, and the BB's 1bb is dead.
    let (line, _) = flop(&game, "BTN r2.5, SB c, BB f");
    let line = game.line(line);
    assert_eq!((line.players, &line.seats[..2]), (2, &[0, 2][..]));
    assert_eq!(&line.put_in[..3], &[250, 100, 250]);

    // At 10bb there is no 3-way flop after a 3-bet, but three players can be all-in.
    let short = Game::new(&three_handed_short(), [9, 9, 9], Game::DEFAULT_MAX_MEMORY).unwrap();
    let Node::Terminal { index } = short.node(at(&short, "BTN r2.5, SB a, BB c, BTN c")) else {
        panic!("three all-ins end the preflop");
    };
    let all_in = short.terminal(index);
    assert_eq!(
        (all_in.kind, all_in.raked, all_in.in_hand),
        (TerminalKind::Showdown, true, 0b111)
    );
    assert_eq!(&all_in.put_in[..3], &[1000, 1000, 1000]);
    assert!(
        short
            .terminals()
            .iter()
            .any(|t| t.in_hand.count_ones() == 3)
    );
}

/// The payoff of each seat at a preflop terminal of `game`, found by `path`, when the seats
/// hold `strengths`: 0 the weakest, 2 the best, as `every_terminal_pays…` ranks them.
fn pays_at(game: &Game, path: &str, strengths: [usize; 3]) -> [f64; 3] {
    let Node::Terminal { index } = game.node(at(game, path)) else {
        panic!("`{path}` does not end the hand before the flop");
    };
    pays(game, game.terminal(index), strengths)
}

fn pays(game: &Game, terminal: &Terminal, strengths: [usize; 3]) -> [f64; 3] {
    let ranks = strengths
        .map(|s| evaluate(cards(["2c3d4h6s8c", "AsAh2c3d7h", "AsAhAd3c7h"][s])))
        .to_vec();
    std::array::from_fn(|seat| game.payoff(terminal, seat, &ranks))
}

#[test]
fn three_way_showdowns_split_the_pot_among_the_best_hands() {
    // Seats are SB, BB, BTN. Each case is worked by hand from config A's rake, 5% capped at
    // 6bb: the best hands split the pot less the rake, and every other seat loses what it put
    // in.
    let short = Game::new(&three_handed_short(), [1, 1, 1], Game::DEFAULT_MAX_MEMORY).unwrap();
    // All three all-in for 10bb: a 30bb pot, 1.5bb raked, 28.5bb to share.
    let all_in = "BTN r2.5, SB a, BB c, BTN c";
    // A three-way tie: 9.5bb back to each.
    assert_eq!(pays_at(&short, all_in, [1, 1, 1]), [-50.0, -50.0, -50.0]);
    // The SB and the button tie and the BB is worse: 14.25bb each.
    assert_eq!(pays_at(&short, all_in, [2, 0, 2]), [425.0, -1000.0, 425.0]);
    // The BB alone: all 28.5bb.
    assert_eq!(
        pays_at(&short, all_in, [0, 2, 1]),
        [-1000.0, 1850.0, -1000.0]
    );
    // The button opens and folds to the SB's all-in, which the BB calls: a 22.5bb pot with the
    // button's 2.5bb dead in it, 1.125bb raked. The SB and BB tie, 10.6875bb each, and the
    // button's hand, the best of the three, is not read.
    let folded = "BTN r2.5, SB a, BB c, BTN f";
    assert_eq!(pays_at(&short, folded, [1, 1, 2]), [68.75, 68.75, -250.0]);
    assert_eq!(
        pays_at(&short, folded, [0, 1, 2]),
        [-1000.0, 1137.5, -250.0]
    );

    // At 100bb, the 3-way pot of 2.5bb each checked down after the flop: 7.5bb, 0.375bb raked.
    let game = Game::new(&three_handed(), [1, 1, 1], Game::DEFAULT_MAX_MEMORY).unwrap();
    let (line, _) = flop(&game, "BTN r2.5, SB c, BB c");
    let checked_down = game.line(line).terminal(&PostflopTerminal {
        outcome: AbstractOutcome::Showdown,
        in_hand: 0b111,
        put_in: [0; MAX_SEATS],
    });
    assert_eq!(checked_down.in_hand, 0b111);
    assert_eq!(&checked_down.put_in[..3], &[250, 250, 250]);
    assert_eq!(pays(&game, &checked_down, [2, 2, 2]), [-12.5, -12.5, -12.5]);
    assert_eq!(
        pays(&game, &checked_down, [1, 0, 1]),
        [106.25, -250.0, 106.25]
    );
    assert_eq!(
        pays(&game, &checked_down, [0, 0, 2]),
        [-250.0, -250.0, 462.5]
    );

    // Without rake, a three-way tie gives everyone their chips back.
    let free = Game::new(
        &rake_free(three_handed_short()),
        [1, 1, 1],
        Game::DEFAULT_MAX_MEMORY,
    )
    .unwrap();
    assert_eq!(pays_at(&free, all_in, [1, 1, 1]), [0.0, 0.0, 0.0]);
    assert_eq!(pays_at(&free, all_in, [2, 2, 0]), [500.0, 500.0, -1000.0]);
}
