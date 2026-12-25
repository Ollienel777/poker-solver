use proptest::prelude::*;

use super::*;

// ---------------------------------------------------------------------------------------------
// Helpers

fn load(name: &str) -> GameConfig {
    let path = format!("{}/../../configs/{name}.toml", env!("CARGO_MANIFEST_DIR"));
    GameConfig::load(&path).unwrap_or_else(|err| panic!("{path} should load: {err}"))
}

/// Config `name` with `from` replaced by `to`.
fn load_with(name: &str, from: &str, to: &str) -> GameConfig {
    let path = format!("{}/../../configs/{name}.toml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains(from),
        "test setup: {from:?} is not in {name}.toml"
    );
    GameConfig::from_toml(&text.replacen(from, to, 1)).unwrap()
}

/// The tree of a config, checked against every rule by [`check`] if it is small. The 8-handed
/// trees take seconds to check, so the slow suite checks them.
fn build(config: &GameConfig) -> PreflopTree {
    let tree = PreflopTree::build(config, PreflopTree::DEFAULT_MAX_NODES).unwrap();
    if tree.nodes().len() < 100_000 {
        check(config, &tree);
    }
    tree
}

/// The actions at the node a path leads to, as tokens with each raise's bet: `f c r2.5=250`.
fn menu(tree: &PreflopTree, path: &str) -> String {
    let index = tree
        .find(path)
        .unwrap_or_else(|err| panic!("`{path}`: {err}"));
    let PreflopNode::Player { actions, .. } = tree.node(index) else {
        panic!("`{path}` is not a player node: {:?}", tree.node(index));
    };
    let tokens: Vec<String> = actions
        .iter()
        .map(|action| match action.to() {
            Some(to) => format!("{action}={to}"),
            None => action.to_string(),
        })
        .collect();
    tokens.join(" ")
}

/// Who is to act at the node a path leads to.
fn actor(tree: &PreflopTree, path: &str) -> Position {
    match tree.node(tree.find(path).unwrap()) {
        PreflopNode::Player { actor, .. } => tree.positions()[*actor as usize],
        node => panic!("`{path}` is not a player node: {node:?}"),
    }
}

/// The terminal a path leads to: how it ends, what each seat put in, and the positions in hand.
fn end(tree: &PreflopTree, path: &str) -> (PreflopEnd, Vec<Chips>, Vec<Position>) {
    match tree.node(tree.find(path).unwrap()) {
        PreflopNode::Terminal {
            end,
            put_in,
            in_hand,
        } => {
            let in_hand = (0..tree.positions().len())
                .filter(|&seat| in_hand & (1 << seat) != 0)
                .map(|seat| tree.positions()[seat])
                .collect();
            (*end, put_in.clone(), in_hand)
        }
        node => panic!("`{path}` is not a terminal: {node:?}"),
    }
}

/// The betting along a line, kept by the test itself from the actions taken, to check the tree
/// against rules it does not compute the same way.
#[derive(Clone)]
struct Line {
    bet: Vec<Chips>,
    folded: Vec<bool>,
    /// Whether each seat has acted since the last raise.
    acted: Vec<bool>,
    raises: u32,
    /// The smallest bet a full raise may go to.
    min_raise: Chips,
}

/// Walks every line of the tree and checks each node against the rules, kept independently of
/// the builder: whose turn it is, the order and amounts of the actions, the raise cap, and how
/// and with what pot each line ends.
fn check(config: &GameConfig, tree: &PreflopTree) {
    let positions = config.positions();
    let seats = positions.len();
    let live = config.live_stack();
    let limit = rules::commit_limit(live, config.preflop.allin_threshold);
    let blind = |seat: usize| config.blind(positions[seat]);
    let ante = |seat: usize| config.ante(positions[seat]);
    let order: Vec<usize> = config
        .preflop_order()
        .iter()
        .map(|p| positions.iter().position(|q| q == p).unwrap())
        .collect();
    let root = Line {
        bet: (0..seats).map(blind).collect(),
        folded: vec![false; seats],
        acted: vec![false; seats],
        raises: 0,
        min_raise: 2 * config.effective_blind(),
    };

    let mut stack = vec![(PreflopTree::ROOT, root, None::<usize>)];
    while let Some((index, line, last)) = stack.pop() {
        let faced = *line.bet.iter().max().unwrap();
        let in_hand: Vec<usize> = (0..seats).filter(|&s| !line.folded[s]).collect();
        let behind: Vec<usize> = in_hand
            .iter()
            .copied()
            .filter(|&s| line.bet[s] < live)
            .collect();
        // Seats still to act: in hand, with chips behind, and either not yet acted since the
        // last raise or short of the bet faced.
        let to_act = |s: usize| {
            !line.folded[s] && line.bet[s] < live && (!line.acted[s] || line.bet[s] < faced)
        };
        match tree.node(index) {
            PreflopNode::Player {
                actor,
                actions,
                children,
            } => {
                let me = *actor as usize;
                assert!(
                    in_hand.len() >= 2,
                    "node {index}: a decision with one player"
                );
                assert!(to_act(me), "node {index}: {} is not to act", positions[me]);
                // The actor is the first seat after the last actor, in the order of action, that
                // must still act.
                if let Some(last) = last {
                    let from = order.iter().position(|&s| s == last).unwrap();
                    let next = (1..=seats)
                        .map(|step| order[(from + step) % seats])
                        .find(|&s| to_act(s));
                    assert_eq!(next, Some(me), "node {index}: the wrong seat acts");
                }
                assert_eq!(actions.len(), children.len());
                let own = line.bet[me];
                let facing = own < faced;
                assert_eq!(
                    actions[0],
                    if facing {
                        PreflopAction::Fold
                    } else {
                        PreflopAction::Check
                    },
                    "node {index}"
                );
                let calls = actions.contains(&PreflopAction::Call);
                let completes = config.preflop.limps == Limps::Blinds
                    && blind(me) > 0
                    && blind(me) < config.effective_blind();
                assert_eq!(
                    calls,
                    facing && (line.raises > 0 || completes),
                    "node {index}: {:?}",
                    actions
                );
                let raises: Vec<&PreflopAction> =
                    actions.iter().filter(|a| a.to().is_some()).collect();
                assert!(raises.len() <= 1, "node {index}: two raises");
                if line.raises >= config.preflop.max_raises || live <= faced {
                    assert!(raises.is_empty(), "node {index}: a raise past the cap");
                } else {
                    assert_eq!(raises.len(), 1, "node {index}: no raise under the cap");
                }
                for raise in raises {
                    let to = raise.to().unwrap();
                    assert!(to > faced, "node {index}: a raise that adds nothing");
                    match raise {
                        PreflopAction::AllIn { .. } => assert_eq!(to, live),
                        _ => {
                            assert!(to >= line.min_raise, "node {index}: under the minimum");
                            assert!(to < live && to <= limit, "node {index}: not all-in");
                        }
                    }
                }
                for (&action, &child) in actions.iter().zip(children).rev() {
                    let mut next = line.clone();
                    next.acted[me] = true;
                    match action {
                        PreflopAction::Fold => next.folded[me] = true,
                        PreflopAction::Check => {}
                        PreflopAction::Call => next.bet[me] = faced,
                        PreflopAction::Raise { to, .. } | PreflopAction::AllIn { to } => {
                            let increment = to - faced;
                            if to >= line.min_raise {
                                next.min_raise = to + increment;
                            }
                            next.bet[me] = to;
                            next.raises += 1;
                            next.acted = vec![false; seats];
                            next.acted[me] = true;
                        }
                    }
                    stack.push((child, next, Some(me)));
                }
            }
            PreflopNode::Terminal {
                end,
                put_in,
                in_hand: mask,
            } => {
                let expected: Vec<Chips> = (0..seats).map(|s| ante(s) + line.bet[s]).collect();
                assert_eq!(put_in, &expected, "node {index}: what each seat put in");
                let mask_seats: Vec<usize> = (0..seats).filter(|&s| mask & (1 << s) != 0).collect();
                assert_eq!(mask_seats, in_hand, "node {index}: who is in hand");
                match end {
                    PreflopEnd::Fold { winner } => {
                        assert_eq!(in_hand, [*winner as usize], "node {index}");
                    }
                    PreflopEnd::AllIn | PreflopEnd::Flop => {
                        assert!(in_hand.len() >= 2, "node {index}");
                        assert!(
                            !(0..seats).any(to_act),
                            "node {index}: the betting ended with a seat to act"
                        );
                        let flop = behind.len() >= 2;
                        assert_eq!(*end == PreflopEnd::Flop, flop, "node {index}");
                        if flop {
                            // Everyone in sees the flop for the same bet.
                            assert!(in_hand.iter().all(|&s| line.bet[s] == faced));
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Heads-up

#[test]
fn heads_up_tree_by_hand() {
    let tree = build(&load("hu"));
    // The button posts the small blind, acts first, and opens with `open`: no seat is the SB.
    assert_eq!(tree.positions(), [Position::Bb, Position::Btn]);
    assert_eq!(actor(&tree, ""), Position::Btn);
    assert_eq!(menu(&tree, ""), "f c r2.5=250");

    // A limp: the BB checks or raises it to 3.5bb, 2.5 + 1 per limper. The button, in position,
    // 3-bets to 3x, the BB 4-bets to 2.3x, and the button's 5-bet, 2.3 x 2,415 = 5,555, is past
    // 40% of the stack and goes all-in.
    assert_eq!(menu(&tree, "BTN c"), "x r3.5=350");
    assert_eq!(menu(&tree, "BTN c, BB r3.5"), "f c r3=1050");
    assert_eq!(menu(&tree, "BTN c, BB r3.5, BTN r3"), "f c r2.3=2415");
    assert_eq!(
        menu(&tree, "BTN c, BB r3.5, BTN r3, BB r2.3"),
        "f c a=10000"
    );
    // Four raises: the cap leaves fold or call.
    assert_eq!(menu(&tree, "BTN c, BB r3.5, BTN r3, BB r2.3, BTN a"), "f c");

    // An open: the BB, out of position, 3-bets to 4x, the button 4-bets to 2.3x, and the BB's
    // 5-bet, 2.3 x 2,300 = 5,290, goes all-in.
    assert_eq!(menu(&tree, "BTN r2.5"), "f c r4=1000");
    assert_eq!(menu(&tree, "BTN r2.5, BB r4"), "f c r2.3=2300");
    assert_eq!(menu(&tree, "BTN r2.5, BB r4, BTN r2.3"), "f c a=10000");
    assert_eq!(menu(&tree, "BTN r2.5, BB r4, BTN r2.3, BB a"), "f c");

    let flop = |path: &str, chips: Chips| {
        assert_eq!(
            end(&tree, path),
            (
                PreflopEnd::Flop,
                vec![chips, chips],
                vec![Position::Bb, Position::Btn]
            ),
            "`{path}`"
        );
    };
    flop("BTN c, BB x", 100);
    flop("BTN c, BB r3.5, BTN c", 350);
    flop("BTN c, BB r3.5, BTN r3, BB c", 1050);
    flop("BTN c, BB r3.5, BTN r3, BB r2.3, BTN c", 2415);
    flop("BTN r2.5, BB c", 250);
    flop("BTN r2.5, BB r4, BTN c", 1000);
    flop("BTN r2.5, BB r4, BTN r2.3, BB c", 2300);
    for path in [
        "BTN c, BB r3.5, BTN r3, BB r2.3, BTN a, BB c",
        "BTN r2.5, BB r4, BTN r2.3, BB a, BTN c",
    ] {
        assert_eq!(end(&tree, path).0, PreflopEnd::AllIn, "`{path}`");
        assert_eq!(end(&tree, path).1, [10_000, 10_000], "`{path}`");
    }
    assert_eq!(
        end(&tree, "BTN f"),
        (
            PreflopEnd::Fold { winner: 0 },
            vec![100, 50],
            vec![Position::Bb]
        )
    );
    assert_eq!(
        end(&tree, "BTN r2.5, BB r4, BTN f").0,
        PreflopEnd::Fold { winner: 0 }
    );

    // 10 decisions; 9 folds, 2 all-ins and 7 flops, all heads-up.
    let mut flops = [0; 10];
    flops[2] = 7;
    assert_eq!(
        tree.counts(),
        PreflopCounts {
            player: 10,
            actions: 27,
            folds: 9,
            all_ins: 2,
            flops,
        }
    );
    assert_eq!(tree.counts().nodes(), tree.nodes().len());
}

#[test]
fn without_limps_the_button_folds_or_raises() {
    let tree = build(&load_with("hu", "limps = \"blinds\"", "limps = \"none\""));
    assert_eq!(menu(&tree, ""), "f r2.5=250");
    assert!(tree.find("BTN c").is_err());
    // The root and the open's subtree as before: 5 decisions, 5 folds, 1 all-in and 3 flops.
    assert_eq!(tree.counts().player, 5);
    assert_eq!(tree.counts().nodes(), 14);
}

// ---------------------------------------------------------------------------------------------
// Eight-handed

#[test]
fn config_a_opens_completes_and_three_bets() {
    let tree = build(&load("a"));
    assert_eq!(actor(&tree, ""), Position::Utg);
    // UTG posts no blind, so facing the blinds it folds or opens.
    assert_eq!(menu(&tree, ""), "f r2.5=250");
    // Folded to the SB, it may complete or open to 3x, and if it folds the BB wins.
    assert_eq!(actor(&tree, "CO f"), Position::Btn);
    assert_eq!(actor(&tree, "BTN f"), Position::Sb);
    assert_eq!(menu(&tree, "BTN f"), "f c r3=300");
    assert_eq!(end(&tree, "SB f").0, PreflopEnd::Fold { winner: 1 });
    // The BB checks a complete or raises it to 3.5bb.
    assert_eq!(menu(&tree, "SB c"), "x r3.5=350");
    assert_eq!(
        end(&tree, "SB c, BB x"),
        (
            PreflopEnd::Flop,
            vec![100, 100, 0, 0, 0, 0, 0, 0],
            vec![Position::Sb, Position::Bb]
        )
    );
    // The BB 3-bets the button out of position to 4x, the SB too, and the button 3-bets the CO
    // in position to 3x.
    assert_eq!(menu(&tree, "BTN r2.5, SB f"), "f c r4=1000");
    assert_eq!(menu(&tree, "BTN r2.5"), "f c r4=1000");
    assert_eq!(menu(&tree, "CO r2.5"), "f c r3=750");
    // The illustrative range files' lines are paths of this tree, with their pots.
    let srp = end(
        &tree,
        "UTG f, UTG1 f, LJ f, HJ f, CO f, BTN r2.5, SB f, BB c",
    );
    assert_eq!(srp.1.iter().sum::<Chips>(), 550);
    assert_eq!(srp.2, [Position::Bb, Position::Btn]);
    let threebet = end(&tree, "BTN r2.5, SB f, BB r4, BTN c");
    assert_eq!(threebet.1.iter().sum::<Chips>(), 2050);
    // A cold call makes a 3-way pot.
    let cold = end(&tree, "CO r2.5, BTN c, SB f, BB c");
    assert_eq!(cold.0, PreflopEnd::Flop);
    assert_eq!(cold.2, [Position::Bb, Position::Co, Position::Btn]);
}

#[test]
fn straddle_configs_open_to_5bb_with_no_straddle_code() {
    for name in ["c", "d"] {
        let tree = build(&load(name));
        // UTG1 acts first and opens to 2.5 x the 2bb straddle.
        assert_eq!(actor(&tree, ""), Position::Utg1);
        assert_eq!(menu(&tree, ""), "f r2.5=500");
        // Both blinds post less than the straddle, so both may complete; the SB opens to 3x.
        assert_eq!(menu(&tree, "BTN f"), "f c r3=600");
        assert_eq!(menu(&tree, "SB f"), "f c r2.5=500");
        // The straddler closes: it checks or raises over two limpers to (2.5 + 2) x 2bb.
        assert_eq!(menu(&tree, "SB c, BB c"), "x r4.5=900");
        let limped = end(&tree, "SB c, BB c, UTG x");
        assert_eq!(limped.0, PreflopEnd::Flop);
        // Every seat's 0.5bb ante, and 2bb from each player in.
        assert_eq!(limped.1, [250, 250, 250, 50, 50, 50, 50, 50]);
        assert_eq!(limped.1.iter().sum::<Chips>(), 1000);
        assert_eq!(limped.2, [Position::Sb, Position::Bb, Position::Utg]);
        // The illustrative file's line: the button's open called by the BB, 16.5bb.
        let srp = end(&tree, "BTN r2.5, SB f, BB c, UTG f");
        assert_eq!(srp.1.iter().sum::<Chips>(), 1650);
    }
}

#[test]
fn a_raise_past_the_threshold_goes_all_in() {
    // At 100bb a 4-bet to 23bb stays; at a 50% threshold of 60bb, the 4-bet to 23bb is under
    // 30bb but the 5-bet, 52.9bb, is over it.
    let tree = build(&load_with("hu", "stack_bb = 100.0", "stack_bb = 60.0"));
    assert_eq!(menu(&tree, "BTN r2.5, BB r4"), "f c r2.3=2300");
    assert_eq!(menu(&tree, "BTN r2.5, BB r4, BTN r2.3"), "f c a=6000");
    // With a threshold of 1 nothing converts, and a raise that reaches the stack is all-in by
    // the stack: 2.3 x 2,300 = 5,290 is under 6,000 and stays.
    let tree = build(&load_with(
        "hu",
        "allin_threshold = 0.40",
        "allin_threshold = 1.0",
    ));
    assert_eq!(menu(&tree, "BTN r2.5, BB r4, BTN r2.3"), "f c r2.3=5290");
}

#[test]
fn node_counts_for_every_config() {
    // Measured on #102, with the cap of 3 raises (DECISIONS D28). Configs A and B have no
    // all-in, and the same tree: the cap ends the betting at the 4-bet, at most 2.3 x 14bb =
    // 32.2bb, under 40% of a 100bb stack. In D only a 4-bet of the straddler's raise over two
    // limpers, 2.3 x 36bb, passes 40% of 199.5bb.
    let expected = [
        (
            "a",
            99_548,
            205_149,
            6_061,
            0,
            [21_538, 32_368, 27_006, 13_636, 4_200, 736, 57],
        ),
        (
            "b",
            99_548,
            205_149,
            6_061,
            0,
            [21_538, 32_368, 27_006, 13_636, 4_200, 736, 57],
        ),
        (
            "c",
            99_604,
            205_285,
            6_086,
            62_172,
            [6_676, 11_327, 10_713, 6_126, 2_128, 418, 36],
        ),
        (
            "d",
            99_604,
            205_285,
            6_086,
            15,
            [21_567, 32_379, 27_006, 13_636, 4_200, 736, 57],
        ),
    ];
    for (name, player, actions, folds, all_ins, flops) in expected {
        let tree = PreflopTree::build(&load(name), PreflopTree::DEFAULT_MAX_NODES).unwrap();
        let counts = tree.counts();
        let mut by_players = [0; 10];
        by_players[2..9].copy_from_slice(&flops);
        assert_eq!(
            counts,
            PreflopCounts {
                player,
                actions,
                folds,
                all_ins,
                flops: by_players,
            },
            "config {name}"
        );
        assert_eq!(counts.nodes(), tree.nodes().len());
        // Every node but the root is some action's child.
        assert_eq!(counts.actions + 1, counts.nodes());
    }
}

#[test]
#[ignore = "slow"]
fn every_configs_tree_follows_the_rules() {
    for name in ["hu", "a", "b", "c", "d"] {
        let config = load(name);
        let tree = PreflopTree::build(&config, PreflopTree::DEFAULT_MAX_NODES).unwrap();
        check(&config, &tree);
        for index in (0..tree.nodes().len() as u32).step_by(13) {
            let path = tree.path(index);
            assert_eq!(tree.find(&path), Ok(index), "config {name}: `{path}`");
        }
    }
}

#[test]
fn a_tree_over_the_limit_is_refused() {
    let config = load("a");
    assert_eq!(
        PreflopTree::build(&config, 1_000),
        Err(TreeError::TooLarge { limit: 1_000 })
    );
    assert!(PreflopTree::build(&config, 0).is_err());
    assert_eq!(
        PreflopTree::build(&load("hu"), 28).unwrap().nodes().len(),
        28
    );
    assert!(PreflopTree::build(&load("hu"), 27).is_err());
}

// ---------------------------------------------------------------------------------------------
// Paths

#[test]
fn every_node_is_found_by_its_path() {
    // Every node heads-up, and a spread of config C's, whose paths have every action written.
    for (name, step) in [("hu", 1), ("c", 997)] {
        let tree = build(&load(name));
        for index in (0..tree.nodes().len() as u32).step_by(step) {
            let path = tree.path(index);
            assert_eq!(tree.find(&path), Ok(index), "`{path}`");
        }
    }
    let tree = build(&load("a"));
    assert_eq!(tree.path(PreflopTree::ROOT), "");
    assert_eq!(tree.find(""), Ok(PreflopTree::ROOT));
    assert_eq!(tree.find("  "), Ok(PreflopTree::ROOT));
    let full = "UTG f, UTG1 f, LJ f, HJ f, CO f, BTN r2.5, SB f, BB c";
    let index = tree.find(full).unwrap();
    assert_eq!(tree.path(index), full);
    // Folds may be left out, positions are read in any case, and spaces do not matter.
    assert_eq!(tree.find("BTN r2.5, BB c"), Ok(index));
    assert_eq!(tree.find("  btn r2.5 ,bb   c "), Ok(index));
}

#[test]
fn a_path_that_leads_nowhere_says_why() {
    let tree = build(&load("a"));
    let error = |path: &str| tree.find(path).unwrap_err().to_string();
    assert_eq!(
        error("BTN"),
        "`BTN` is not a position and an action, such as `BTN r2.5`"
    );
    assert_eq!(
        error("MP r2.5"),
        "`MP r2.5` names a position that is not at this table"
    );
    assert_eq!(
        error("BTN r3"),
        "`BTN r3` is not an action there; the actions are `f`, `r2.5`"
    );
    assert_eq!(
        error("BTN r2.5, SB f, BB f, BTN c"),
        "`BTN c` comes after the end of the preflop betting"
    );
    assert_eq!(
        error("SB c, SB r3"),
        "`SB r3` cannot be reached: BB is to act before it and cannot fold"
    );
    assert_eq!(
        error("BTN r2.5, SB f, SB c"),
        "`SB c` comes after its position has folded"
    );
    // The BB with the option checks or raises, so it cannot be folded to reach a later item.
    let error = tree.find("SB c, SB r3").unwrap_err();
    assert_eq!(
        error,
        PreflopPathError::NotToAct {
            item: "SB r3".to_string(),
            actor: Position::Bb,
        }
    );
}

// ---------------------------------------------------------------------------------------------
// Property tests

/// A config of `players` seats, with or without a straddle from the seat after the BB and an
/// ante from every seat, and the given sizes.
#[allow(clippy::too_many_arguments)]
fn random_config(
    players: usize,
    stack_bb: u32,
    straddle: bool,
    ante: bool,
    sizes: [f64; 5],
    threshold: f64,
    limps: bool,
    iso: f64,
    max_raises: u32,
) -> GameConfig {
    let table = Position::table(players).unwrap();
    let mut text = format!("name = \"P\"\nplayers = {players}\nstack_bb = {stack_bb}.0\n");
    let mut forced = vec![(table[0].name(), 0.5), (table[1].name(), 1.0)];
    if players == 2 {
        forced[0].0 = "BTN";
        forced[1].0 = "BB";
    } else if straddle {
        forced.push((table[2].name(), 2.0));
    }
    for (position, amount) in forced {
        text += &format!(
            "\n[[forced_bets]]\nposition = \"{position}\"\namount_bb = {amount:?}\nkind = \"blind\"\n"
        );
    }
    if ante {
        text += "\n[[forced_bets]]\nposition = \"ALL\"\namount_bb = 0.5\nkind = \"ante\"\n";
    }
    let [open, open_sb, threebet_ip, threebet_oop, fourbet] = sizes;
    let limps = if limps { "blinds" } else { "none" };
    text += &format!(
        "\n[rake]\npercent = 5.0\ncap_bb = 6.0\nno_flop_no_drop = true\n\n[preflop]\nopen = {open:?}\n\
         open_sb = {open_sb:?}\nthreebet_ip = {threebet_ip:?}\nthreebet_oop = {threebet_oop:?}\n\
         fourbet = {fourbet:?}\nallin_threshold = {threshold:?}\nlimps = \"{limps}\"\n\
         iso_per_limper = {iso:?}\nmax_raises = {max_raises}\n"
    );
    let config_a = include_str!("../../../../configs/a.toml");
    text += &config_a[config_a.find("[postflop]").unwrap()..];
    GameConfig::from_toml(&text).unwrap_or_else(|err| panic!("{text}\nshould load: {err}"))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// Every node of a random config's tree follows the rules, as `check` keeps them, and is
    /// found by its path.
    #[test]
    fn random_trees_follow_the_rules(
        players in 2usize..=6,
        stack_bb in 5u32..=300,
        straddle in any::<bool>(),
        ante in any::<bool>(),
        sizes in prop::array::uniform5(1.1f64..5.0),
        threshold in 0.05f64..=1.0,
        limps in any::<bool>(),
        iso in 0.0f64..2.0,
        max_raises in 1u32..=5,
    ) {
        let config = random_config(
            players, stack_bb, straddle, ante, sizes, threshold, limps, iso, max_raises,
        );
        let Ok(tree) = PreflopTree::build(&config, 200_000) else {
            return Ok(());
        };
        check(&config, &tree);
        for index in (0..tree.nodes().len() as u32).step_by(7) {
            let path = tree.path(index);
            prop_assert_eq!(tree.find(&path), Ok(index), "`{}`", path);
        }
        prop_assert_eq!(tree.counts().nodes(), tree.nodes().len());
    }
}
