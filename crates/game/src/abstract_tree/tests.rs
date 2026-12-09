use proptest::prelude::*;

use super::*;
use crate::config::StreetSizing;
use crate::tree::{Node, Outcome, PostflopTree, TreeSpec};

fn street(bets: &[f64], raises: &[f64], allin: bool) -> StreetSizing {
    StreetSizing {
        bets: bets.to_vec(),
        raises: raises.to_vec(),
        allin,
    }
}

/// A sizing whose heads-up streets have `heads_up` and whose multiway streets have `multiway`.
fn sizing(
    heads_up: StreetSizing,
    multiway: StreetSizing,
    max_raises: u32,
    allin_threshold: f64,
) -> AbstractSizing {
    AbstractSizing {
        bets: heads_up.bets,
        raises: heads_up.raises,
        allin: heads_up.allin,
        max_raises,
        allin_threshold,
        multiway,
    }
}

/// The configs' sizing: a 75% bet, a raise to 3x and all-in heads-up, three raises, a 0.67
/// threshold, and a 75% bet with no raises multiway.
fn configs_sizing() -> AbstractSizing {
    sizing(
        street(&[0.75], &[3.0], true),
        street(&[0.75], &[], false),
        3,
        0.67,
    )
}

fn spec(players: usize, pot: Chips, stack: Chips, sizing: AbstractSizing) -> AbstractSpec {
    AbstractSpec {
        players,
        pot,
        stack,
        sizing,
        max_nodes: 1_000_000,
    }
}

fn build(spec: AbstractSpec) -> AbstractTree {
    let tree = AbstractTree::build(spec).unwrap();
    check(&tree);
    tree
}

/// The actions at a node as tokens, with each wager's street total: `x b75=300`. At a chance
/// node, the menu of the decision that follows the deal.
fn menu(tree: &AbstractTree, mut index: u32) -> String {
    while let AbstractNode::Chance { child, .. } = *tree.node(index) {
        index = child;
    }
    let AbstractNode::Player { actions, .. } = tree.node(index) else {
        panic!("node {index} is not a player node: {:?}", tree.node(index));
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

/// Follows a path of tokens from the root, passing through chance nodes.
fn at(tree: &AbstractTree, path: &str) -> u32 {
    let mut index = AbstractTree::ROOT;
    for token in path.split_whitespace() {
        while let AbstractNode::Chance { child, .. } = *tree.node(index) {
            index = child;
        }
        let AbstractNode::Player {
            actions, children, ..
        } = tree.node(index)
        else {
            panic!("`{path}`: `{token}` comes after the end of the hand");
        };
        let slot = actions
            .iter()
            .position(|action| action.to_string() == token)
            .unwrap_or_else(|| panic!("`{path}`: no `{token}` among {actions:?}"));
        index = children[slot];
    }
    index
}

fn actor(tree: &AbstractTree, index: u32) -> u8 {
    match tree.node(index) {
        AbstractNode::Player { actor, .. } => *actor,
        node => panic!("node {index} is not a player node: {node:?}"),
    }
}

/// Checks what the rules imply at every node, walking each line with its own record of what
/// each player has put in since the flop and on the street: a folded or all-in player never
/// acts, a bet or raise goes past the bet faced and never past the stack, a call matches it,
/// and each terminal holds the totals the line put in.
fn check(tree: &AbstractTree) {
    let spec = tree.spec();
    let n = spec.players;
    let root = (vec![0 as Chips; n], vec![0 as Chips; n], vec![false; n]);
    let mut stack = vec![(AbstractTree::ROOT, root)];
    while let Some((index, (total, street_bet, folded))) = stack.pop() {
        let in_hand: Vec<usize> = (0..n).filter(|&p| !folded[p]).collect();
        match tree.node(index) {
            AbstractNode::Player {
                actor,
                actions,
                children,
                ..
            } => {
                let me = *actor as usize;
                assert!(!folded[me], "node {index}: a folded player acts");
                assert!(
                    total[me] < spec.stack,
                    "node {index}: an all-in player acts"
                );
                assert!(in_hand.len() >= 2, "node {index}");
                assert_eq!(actions.len(), children.len());
                let faced = *street_bet.iter().max().unwrap();
                for (&action, &child) in actions.iter().zip(children) {
                    let (mut total, mut street_bet, mut folded) =
                        (total.clone(), street_bet.clone(), folded.clone());
                    let to = match action {
                        Action::Fold => {
                            folded[me] = true;
                            street_bet[me]
                        }
                        Action::Check => {
                            assert_eq!(street_bet[me], faced, "node {index}: a check facing a bet");
                            faced
                        }
                        Action::Call => {
                            assert!(street_bet[me] < faced, "node {index}: a call of nothing");
                            faced
                        }
                        Action::Bet { to, .. }
                        | Action::Raise { to, .. }
                        | Action::AllIn { to } => {
                            assert!(to > faced, "node {index}: a wager that adds nothing");
                            to
                        }
                    };
                    total[me] += to - street_bet[me];
                    street_bet[me] = to;
                    assert!(total[me] <= spec.stack, "node {index}: past the stack");
                    if let Action::AllIn { .. } = action {
                        assert_eq!(total[me], spec.stack, "node {index}: an all-in short");
                    }
                    stack.push((child, (total, street_bet, folded)));
                }
            }
            AbstractNode::Chance { child, .. } => {
                assert!(in_hand.len() >= 2, "node {index}: a deal with one player");
                stack.push((*child, (total, vec![0; n], folded)));
            }
            AbstractNode::Terminal {
                outcome,
                contributions,
                in_hand: mask,
                street,
            } => {
                assert_eq!(
                    contributions, &total,
                    "node {index}: what each player put in"
                );
                let mask_players: Vec<usize> = (0..n).filter(|&p| mask & (1 << p) != 0).collect();
                assert_eq!(mask_players, in_hand, "node {index}: who is in hand");
                match outcome {
                    AbstractOutcome::Fold { winner } => {
                        assert_eq!(in_hand, [*winner as usize], "node {index}");
                        let most = *contributions.iter().max().unwrap();
                        assert_eq!(contributions[*winner as usize], most, "node {index}");
                    }
                    AbstractOutcome::Showdown => {
                        assert_eq!(*street, Street::River, "node {index}");
                        assert!(in_hand.len() >= 2, "node {index}");
                        // Everyone still in has put in the same, and no folded player more.
                        let first = contributions[in_hand[0]];
                        assert!(in_hand.iter().all(|&p| contributions[p] == first));
                        assert!(contributions.iter().all(|&c| c <= first));
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Heads-up: the postflop tree, node for node

#[test]
fn heads_up_it_is_the_postflop_tree_node_for_node() {
    let cases = [
        (550, 9750, configs_sizing()),
        (200, 9900, configs_sizing()),
        (4650, 7700, configs_sizing()),
        (1000, 1500, configs_sizing()),
        (
            1000,
            10_000,
            sizing(
                street(&[0.33, 1.0], &[2.5], true),
                street(&[0.5], &[], false),
                2,
                0.6,
            ),
        ),
        (
            300,
            900,
            sizing(
                street(&[0.5], &[], false),
                street(&[0.5], &[], false),
                0,
                1.0,
            ),
        ),
    ];
    for (pot, stack, sizing) in cases {
        let heads_up = sizing.heads_up();
        let ours = build(spec(2, pot, stack, sizing));
        let theirs =
            PostflopTree::build(TreeSpec::new(Street::Flop, pot, stack, heads_up)).unwrap();
        assert_eq!(
            ours.nodes().len(),
            theirs.nodes().len(),
            "pot {pot}, stack {stack}"
        );
        for (index, (a, b)) in ours.nodes().iter().zip(theirs.nodes()).enumerate() {
            let same = match (a, b) {
                (
                    AbstractNode::Player {
                        street,
                        actor,
                        actions,
                        children,
                    },
                    Node::Player {
                        street: s,
                        actor: p,
                        actions: x,
                        children: c,
                    },
                ) => street == s && *actor as usize == p.index() && actions == x && children == c,
                (
                    AbstractNode::Chance { street, child },
                    Node::Chance {
                        street: s,
                        child: c,
                    },
                ) => street == s && child == c,
                (
                    AbstractNode::Terminal {
                        street,
                        outcome,
                        contributions,
                        ..
                    },
                    Node::Terminal {
                        street: s,
                        outcome: o,
                        contributions: c,
                    },
                ) => {
                    let outcome_same = match (outcome, o) {
                        (AbstractOutcome::Fold { winner }, Outcome::Fold { winner: w }) => {
                            *winner as usize == w.index()
                        }
                        (AbstractOutcome::Showdown, Outcome::Showdown) => true,
                        _ => false,
                    };
                    street == s && outcome_same && contributions == c
                }
                _ => false,
            };
            assert!(
                same,
                "pot {pot}, stack {stack}, node {index}: {a:?} against {b:?}"
            );
        }
        assert_eq!(ours.counts(), theirs.counts());
    }
}

// ---------------------------------------------------------------------------------------------
// Multiway

#[test]
fn three_way_streets_have_one_bet_and_no_raise() {
    // A 3-way flop of 15bb with 90bb behind: a 75% bet, then fold or call each.
    let tree = build(spec(3, 1500, 9000, configs_sizing()));
    assert_eq!(actor(&tree, at(&tree, "")), 0);
    assert_eq!(menu(&tree, at(&tree, "")), "x b75=1125");
    assert_eq!(menu(&tree, at(&tree, "x")), "x b75=1125");
    assert_eq!(actor(&tree, at(&tree, "x x")), 2);
    // Facing a bet multiway: fold or call, no raise.
    assert_eq!(menu(&tree, at(&tree, "b75")), "f c");
    assert_eq!(actor(&tree, at(&tree, "b75 c")), 2);
    // A check after a bet comes back round: the first checker faces the bet last.
    assert_eq!(actor(&tree, at(&tree, "x b75 c")), 0);
    // Checked through, the turn deals a 3-way street again.
    let turn = at(&tree, "x x x");
    assert!(matches!(
        tree.node(turn),
        AbstractNode::Chance {
            street: Street::Turn,
            ..
        }
    ));
    assert_eq!(menu(&tree, at(&tree, "x x x x")), "x b75=1125");
    // A fold makes the turn heads-up: the heads-up sizing has a raise, and all-in.
    let turn_bet = at(&tree, "b75 f c b75");
    assert_eq!(tree.node(turn_bet).street(), Street::Turn);
    // The pot on the turn is 1500 + 2 x 1125 = 3750, so a 75% bet is 2813.
    assert_eq!(menu(&tree, at(&tree, "b75 f c")), "x b75=2813 a=7875");
    assert_eq!(
        menu(&tree, turn_bet),
        "f c r3=8438".replace("r3=8438", "a=7875")
    );
    // Two folds end the hand.
    let fold = at(&tree, "b75 f f");
    assert_eq!(
        tree.node(fold),
        &AbstractNode::Terminal {
            street: Street::Flop,
            outcome: AbstractOutcome::Fold { winner: 0 },
            contributions: vec![1125, 0, 0],
            in_hand: 1,
        }
    );
}

#[test]
fn counting_without_building_gives_the_built_counts() {
    for players in 2..=5 {
        for (pot, stack) in [(550, 9750), (1500, 9000), (4000, 2000), (200, 9900)] {
            let spec = spec(players, pot, stack, configs_sizing());
            let tree = build(spec.clone());
            assert_eq!(
                AbstractTree::count(&spec).unwrap(),
                tree.counts(),
                "{players} players, pot {pot}, stack {stack}"
            );
        }
    }
    let raised = sizing(
        street(&[0.5, 1.0], &[2.5], true),
        street(&[0.5], &[2.0], true),
        2,
        0.8,
    );
    let spec = spec(4, 800, 5000, raised);
    assert_eq!(AbstractTree::count(&spec).unwrap(), build(spec).counts());
}

#[test]
fn inputs_that_make_no_sense_are_refused() {
    for players in [0, 1, 10] {
        assert!(AbstractTree::build(spec(players, 100, 100, configs_sizing())).is_err());
    }
    assert!(AbstractTree::build(spec(2, 100, 0, configs_sizing())).is_err());
    let mut tiny = spec(3, 1500, 9000, configs_sizing());
    tiny.max_nodes = 10;
    assert_eq!(
        AbstractTree::build(tiny),
        Err(TreeError::TooLarge { limit: 10 })
    );
    let mut bad = configs_sizing();
    bad.multiway.bets.clear();
    assert!(AbstractTree::build(spec(3, 1500, 9000, bad)).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// Random pots, stacks and sizings follow the rules `check` keeps, and count as built.
    #[test]
    fn random_trees_follow_the_rules(
        players in 2usize..=5,
        pot in 0u32..5000,
        stack in 100u32..20_000,
        bets in prop::collection::vec(0.1f64..2.0, 1..=2),
        raises in prop::collection::vec(1.5f64..4.0, 0..=1),
        allin in any::<bool>(),
        multi_bet in 0.1f64..2.0,
        max_raises in 0u32..=3,
        threshold in 0.3f64..=1.0,
    ) {
        let sizing = sizing(
            street(&bets, &raises, allin),
            street(&[multi_bet], &[], false),
            max_raises,
            threshold,
        );
        let spec = AbstractSpec { max_nodes: 200_000, ..spec(players, pot, stack, sizing) };
        let Ok(tree) = AbstractTree::build(spec.clone()) else {
            return Ok(());
        };
        check(&tree);
        prop_assert_eq!(AbstractTree::count(&spec).unwrap(), tree.counts());
    }
}
