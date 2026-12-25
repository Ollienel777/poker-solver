//! The small postflop tree inside the preflop solve, for any number of players.
//!
//! An [`AbstractTree`] holds every betting line from the flop to the end of the hand for the
//! players who see a flop in the abstracted game. The preflop solver leads each line of its
//! preflop tree that ends at a flop into one, shared by every line that reaches the flop with
//! the same players, pot and stack (DECISIONS D28), so a pot of any size, from heads-up to
//! eight-way, is played on it (D27).
//!
//! # Inputs
//!
//! An [`AbstractSpec`] gives the number of players who see the flop, 2 to 9, numbered 0, 1, …
//! in the order they act after the flop; the pot at the flop; the chips each has behind, the
//! same for all of them since live stacks are equal (DECISIONS P7); and an [`AbstractSizing`].
//! Amounts are whole chips.
//!
//! # Rules
//!
//! The rules are those of the heads-up tree in [`crate::tree`], for any number of players:
//!
//! - **Sizing.** Each street is sized by [`AbstractSizing::heads_up`] when two players start it
//!   and by [`AbstractSizing::multiway`] when three or more do. A 3-way flop that is heads-up by
//!   the turn plays the heads-up sizing from the turn on.
//! - **Actions.** With no bet to face, a player checks or bets; facing one, a player folds,
//!   calls or raises. Sizes, the 1bb minimum bet, the minimum raise, the all-in conversions by
//!   the stack and by `allin_threshold` × the stack at the flop (counting what a player has put
//!   in since the flop), the raise cap after the opening bet, duplicate removal and the order of
//!   actions are as in [`crate::tree`], through the same [`rules`].
//! - **Turns.** On each street the players still in with chips behind act in order, starting
//!   with the first of them. A bet or raise makes every other player still in with chips behind
//!   act again.
//! - **How a street ends.** A fold takes the player out of the hand. When one player is left,
//!   the hand is over and that player wins. Otherwise a street ends once every player still in
//!   with chips behind has acted since the last bet or raise and matched it. On the river that is
//!   a showdown among the players still in. Before it, a chance node deals the next street; if
//!   at most one player still in has chips behind, the remaining streets are dealt with no
//!   decisions, to a showdown.
//!
//! At two players these are exactly the heads-up tree's rules, so the tree is node for node the
//! [`PostflopTree`](crate::tree::PostflopTree) of [`AbstractSizing::heads_up`], which a test
//! checks.
//!
//! # Layout
//!
//! An arena in depth-first pre-order from [`AbstractTree::ROOT`], as in [`crate::tree`].
//!
//! # Counting without building
//!
//! At 8 players the preflop tree's flops need hundreds of distinct trees, too many to build
//! just to learn their size. [`AbstractTree::count`] counts a tree's nodes without making them:
//! below a chance node, the tree depends only on the street it deals, the number of players
//! still in, what each of them has put in (the same for all) and the pot, so each such subtree
//! is counted once and its counts reused.

use std::collections::HashMap;

use crate::config::{AbstractSizing, CHIPS_PER_BB, Chips, Invalid, PostflopSizing};
use crate::rules::{self, Stake};
use crate::tree::{Action, NodeCounts, Street, StreetCounts, TreeError};

/// The most players a table seats.
const MAX_SEATS: usize = 9;

/// What an abstract tree is built from.
#[derive(Debug, Clone, PartialEq)]
pub struct AbstractSpec {
    /// The players who see the flop, 2 to 9.
    pub players: usize,
    /// The pot at the flop.
    pub pot: Chips,
    /// The chips each player has behind at the flop.
    pub stack: Chips,
    pub sizing: AbstractSizing,
    /// The most nodes [`AbstractTree::build`] may make.
    pub max_nodes: u32,
}

/// How a terminal ends the hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbstractOutcome {
    /// Every other player folded, and the player `winner` takes the pot.
    Fold { winner: u8 },
    /// The players still in show down on the river.
    Showdown,
}

/// A node of the tree.
#[derive(Debug, Clone, PartialEq)]
pub enum AbstractNode {
    /// A decision by the player `actor`. `children[i]` is the node that `actions[i]` leads to.
    Player {
        street: Street,
        actor: u8,
        actions: Vec<Action>,
        children: Vec<u32>,
    },
    /// Deals the card or cards of `street`. Its one child is the betting that follows.
    Chance { street: Street, child: u32 },
    /// The end of the hand. `contributions` holds the chips each player put in since the flop,
    /// and bit `p` of `in_hand` is set for each player `p` that has not folded.
    Terminal {
        street: Street,
        outcome: AbstractOutcome,
        contributions: Vec<Chips>,
        in_hand: u16,
    },
}

impl AbstractNode {
    /// The street the node belongs to. A chance node belongs to the street it deals.
    pub fn street(&self) -> Street {
        match *self {
            AbstractNode::Player { street, .. }
            | AbstractNode::Chance { street, .. }
            | AbstractNode::Terminal { street, .. } => street,
        }
    }

    /// The node's children: one per action at a player node, one at a chance node and none at a
    /// terminal.
    pub fn children(&self) -> &[u32] {
        match self {
            AbstractNode::Player { children, .. } => children,
            AbstractNode::Chance { child, .. } => std::slice::from_ref(child),
            AbstractNode::Terminal { .. } => &[],
        }
    }
}

/// The abstract postflop tree of a spec. The module documentation states its rules.
#[derive(Debug, Clone, PartialEq)]
pub struct AbstractTree {
    spec: AbstractSpec,
    nodes: Vec<AbstractNode>,
}

impl AbstractTree {
    /// The index of the root.
    pub const ROOT: u32 = 0;

    /// Builds the tree. Fails if an input makes no sense, or if the tree would have more than
    /// `spec.max_nodes` nodes.
    pub fn build(spec: AbstractSpec) -> Result<AbstractTree, TreeError> {
        let builder = Builder::new(&spec)?;
        let nodes = builder.build(spec.max_nodes)?;
        Ok(AbstractTree { spec, nodes })
    }

    /// The node counts of the tree of `spec`, without building it. `spec.max_nodes` is ignored.
    pub fn count(spec: &AbstractSpec) -> Result<NodeCounts, TreeError> {
        let builder = Builder::new(spec)?;
        let mut memo = HashMap::new();
        Ok(builder.count(builder.root(), &mut memo))
    }

    pub fn spec(&self) -> &AbstractSpec {
        &self.spec
    }

    /// Every node, in pre-order from the root.
    pub fn nodes(&self) -> &[AbstractNode] {
        &self.nodes
    }

    pub fn node(&self, index: u32) -> &AbstractNode {
        &self.nodes[index as usize]
    }

    /// Node counts per street.
    pub fn counts(&self) -> NodeCounts {
        let mut counts = NodeCounts::default();
        for node in &self.nodes {
            let street = street_mut(&mut counts, node.street());
            match node {
                AbstractNode::Player { actions, .. } => {
                    street.player += 1;
                    street.actions += actions.len();
                }
                AbstractNode::Chance { .. } => street.chance += 1,
                AbstractNode::Terminal {
                    outcome: AbstractOutcome::Fold { .. },
                    ..
                } => street.fold += 1,
                AbstractNode::Terminal {
                    outcome: AbstractOutcome::Showdown,
                    ..
                } => street.showdown += 1,
            }
        }
        counts
    }
}

fn street_mut(counts: &mut NodeCounts, street: Street) -> &mut StreetCounts {
    match street {
        Street::Flop => &mut counts.flop,
        Street::Turn => &mut counts.turn,
        Street::River => &mut counts.river,
    }
}

fn add(sum: &mut NodeCounts, more: &NodeCounts) {
    for street in Street::ALL {
        let (to, from) = (street_mut(sum, street), more.street(street));
        to.player += from.player;
        to.actions += from.actions;
        to.chance += from.chance;
        to.fold += from.fold;
        to.showdown += from.showdown;
    }
}

/// The betting so far, at a decision.
#[derive(Debug, Clone, Copy)]
struct State {
    street: Street,
    actor: u8,
    /// Chips each player has put in since the flop, and on this street.
    total: [Chips; MAX_SEATS],
    street_bet: [Chips; MAX_SEATS],
    folded: u16,
    /// Players who must still act before the street can end.
    to_act: u16,
    /// The last bet or raise increment on this street; 0 before anyone bets.
    last_increment: Chips,
    /// Raises on this street after the opening bet.
    raises: u32,
    /// Whether three or more players started this street.
    multiway: bool,
}

/// A node the builder has still to make.
enum Pending {
    Decision(State),
    /// Deals `street`, with the players having put in `total`.
    Chance {
        street: Street,
        total: [Chips; MAX_SEATS],
        folded: u16,
    },
    Terminal {
        street: Street,
        outcome: AbstractOutcome,
        total: [Chips; MAX_SEATS],
        folded: u16,
    },
}

/// What the subtree below a chance node depends on: the street it deals, the players still in,
/// what each of them has put in, and the pot.
type ChanceKey = (Street, u32, Chips, Chips);

struct Builder {
    players: usize,
    pot: Chips,
    stack: Chips,
    heads_up: PostflopSizing,
    multiway: PostflopSizing,
    /// The most a player may have put in after a bet or raise that is not all-in.
    limit: Chips,
}

impl Builder {
    fn new(spec: &AbstractSpec) -> Result<Builder, TreeError> {
        if !(2..=MAX_SEATS).contains(&spec.players) {
            let reason = format!("is {}; a pot has 2 to {MAX_SEATS} players", spec.players);
            return Err(Invalid::new("players", reason).into());
        }
        if spec.stack == 0 {
            let reason = "is 0; the players need chips to bet for there to be a decision";
            return Err(Invalid::new("stack", reason).into());
        }
        if spec.max_nodes == 0 {
            return Err(Invalid::new("max_nodes", "is 0; a tree has at least its root").into());
        }
        let total = u64::from(spec.pot) + spec.players as u64 * u64::from(spec.stack);
        if total > u64::from(Chips::MAX) {
            let reason = format!(
                "is {} with {} stacks of {}; the pot plus every stack must fit in {} chips",
                spec.pot,
                spec.players,
                spec.stack,
                Chips::MAX
            );
            return Err(Invalid::new("pot", reason).into());
        }
        let heads_up = spec.sizing.heads_up();
        let multiway = spec.sizing.multiway();
        heads_up.check("sizing")?;
        multiway.check("sizing.multiway")?;
        Ok(Builder {
            players: spec.players,
            pot: spec.pot,
            stack: spec.stack,
            limit: rules::commit_limit(spec.stack, spec.sizing.allin_threshold),
            heads_up,
            multiway,
        })
    }

    fn everyone(&self) -> u16 {
        (1u16 << self.players) - 1
    }

    /// Players still in with chips behind.
    fn behind(&self, total: &[Chips; MAX_SEATS], folded: u16) -> u16 {
        (0..self.players)
            .filter(|&p| folded & (1 << p) == 0 && total[p] < self.stack)
            .fold(0, |mask, p| mask | (1 << p))
    }

    fn root(&self) -> Pending {
        self.dealt(Street::Flop, [0; MAX_SEATS], 0)
    }

    fn build(&self, max_nodes: u32) -> Result<Vec<AbstractNode>, TreeError> {
        let mut nodes: Vec<AbstractNode> = Vec::new();
        let mut work: Vec<(Pending, Option<(u32, usize)>)> = vec![(self.root(), None)];
        while let Some((pending, parent)) = work.pop() {
            let index = u32::try_from(nodes.len()).expect("the node limit is a u32");
            if let Some((parent, slot)) = parent {
                match &mut nodes[parent as usize] {
                    AbstractNode::Player { children, .. } => children[slot] = index,
                    AbstractNode::Chance { child, .. } => *child = index,
                    AbstractNode::Terminal { .. } => unreachable!("a terminal has no children"),
                }
            }
            match pending {
                Pending::Decision(state) => {
                    let actions = self.actions(&state);
                    for (slot, &action) in actions.iter().enumerate().rev() {
                        work.push((self.after(&state, action), Some((index, slot))));
                    }
                    nodes.push(AbstractNode::Player {
                        street: state.street,
                        actor: state.actor,
                        children: vec![0; actions.len()],
                        actions,
                    });
                }
                Pending::Chance {
                    street,
                    total,
                    folded,
                } => {
                    work.push((self.dealt(street, total, folded), Some((index, 0))));
                    nodes.push(AbstractNode::Chance { street, child: 0 });
                }
                Pending::Terminal {
                    street,
                    outcome,
                    total,
                    folded,
                } => nodes.push(AbstractNode::Terminal {
                    street,
                    outcome,
                    contributions: total[..self.players].to_vec(),
                    in_hand: self.everyone() & !folded,
                }),
            }
            if nodes.len() + work.len() > max_nodes as usize {
                return Err(TreeError::TooLarge { limit: max_nodes });
            }
        }
        Ok(nodes)
    }

    /// The counts of the subtree a pending node roots, each chance node's subtree counted once
    /// for each key.
    fn count(&self, pending: Pending, memo: &mut HashMap<ChanceKey, NodeCounts>) -> NodeCounts {
        let mut counts = NodeCounts::default();
        match pending {
            Pending::Decision(state) => {
                let actions = self.actions(&state);
                let street = street_mut(&mut counts, state.street);
                street.player += 1;
                street.actions += actions.len();
                for action in actions {
                    let below = self.count(self.after(&state, action), memo);
                    add(&mut counts, &below);
                }
            }
            Pending::Chance {
                street,
                total,
                folded,
            } => {
                street_mut(&mut counts, street).chance += 1;
                let in_hand = self.everyone() & !folded;
                let first = in_hand.trailing_zeros() as usize;
                let pot = self.pot + total.iter().sum::<Chips>();
                let key = (street, in_hand.count_ones(), total[first], pot);
                let below = match memo.get(&key) {
                    Some(below) => *below,
                    None => {
                        let below = self.count(self.dealt(street, total, folded), memo);
                        memo.insert(key, below);
                        below
                    }
                };
                add(&mut counts, &below);
            }
            Pending::Terminal {
                street, outcome, ..
            } => {
                let street = street_mut(&mut counts, street);
                match outcome {
                    AbstractOutcome::Fold { .. } => street.fold += 1,
                    AbstractOutcome::Showdown => street.showdown += 1,
                }
            }
        }
        counts
    }

    /// The actions at a decision, in the documented order.
    fn actions(&self, state: &State) -> Vec<Action> {
        let me = state.actor as usize;
        let sizing = if state.multiway {
            &self.multiway
        } else {
            &self.heads_up
        };
        let street_sizing = sizing.street(state.street);
        let actor = Stake {
            street: state.street_bet[me],
            total: state.total[me],
            behind: self.stack - state.total[me],
        };
        let faced = state.street_bet[..self.players]
            .iter()
            .copied()
            .max()
            .unwrap_or(0);

        if faced == actor.street {
            let pot = self.pot + state.total.iter().sum::<Chips>();
            let bets = rules::bets(
                pot,
                &street_sizing.bets,
                street_sizing.allin,
                CHIPS_PER_BB,
                actor,
                self.limit,
            );
            let bets = bets.into_iter().map(|wager| match wager.size {
                Some(fraction) => Action::Bet {
                    to: wager.to,
                    fraction,
                },
                None => Action::AllIn { to: wager.to },
            });
            std::iter::once(Action::Check).chain(bets).collect()
        } else {
            let raises = if rules::under_raise_cap(state.raises, sizing.max_raises) {
                rules::raises(
                    faced,
                    state.last_increment,
                    &street_sizing.raises,
                    street_sizing.allin,
                    actor,
                    self.limit,
                )
            } else {
                Vec::new()
            };
            let raises = raises.into_iter().map(|wager| match wager.size {
                Some(multiple) => Action::Raise {
                    to: wager.to,
                    multiple,
                },
                None => Action::AllIn { to: wager.to },
            });
            [Action::Fold, Action::Call]
                .into_iter()
                .chain(raises)
                .collect()
        }
    }

    /// The node that `action` at `state` leads to.
    fn after(&self, state: &State, action: Action) -> Pending {
        let me = state.actor as usize;
        let bit = 1u16 << me;
        let faced = state.street_bet[..self.players]
            .iter()
            .copied()
            .max()
            .unwrap_or(0);
        let mut next = *state;
        next.to_act &= !bit;
        match action {
            Action::Fold => {
                next.folded |= bit;
                let in_hand = self.everyone() & !next.folded;
                if in_hand.count_ones() == 1 {
                    return Pending::Terminal {
                        street: state.street,
                        outcome: AbstractOutcome::Fold {
                            winner: in_hand.trailing_zeros() as u8,
                        },
                        total: next.total,
                        folded: next.folded,
                    };
                }
            }
            Action::Check => {}
            Action::Call => {
                next.total[me] += faced - state.street_bet[me];
                next.street_bet[me] = faced;
            }
            Action::Bet { to, .. } | Action::Raise { to, .. } | Action::AllIn { to } => {
                next.total[me] += to - state.street_bet[me];
                next.street_bet[me] = to;
                next.last_increment = rules::next_increment(faced, to, state.last_increment);
                if faced > state.street_bet[me] {
                    next.raises += 1;
                }
                next.to_act = self.behind(&next.total, next.folded) & !bit;
            }
        }
        // The next player in order, after the actor, who must still act.
        let actor = (1..=self.players)
            .map(|step| ((me + step) % self.players) as u8)
            .find(|&p| next.to_act & (1 << p) != 0);
        match actor {
            Some(actor) => Pending::Decision(State { actor, ..next }),
            None => self.street_end(state.street, next.total, next.folded),
        }
    }

    /// What follows the end of the betting on `street`.
    fn street_end(&self, street: Street, total: [Chips; MAX_SEATS], folded: u16) -> Pending {
        match street.next() {
            Some(next) => Pending::Chance {
                street: next,
                total,
                folded,
            },
            None => Pending::Terminal {
                street,
                outcome: AbstractOutcome::Showdown,
                total,
                folded,
            },
        }
    }

    /// The first decision of `street`, or, when at most one player still in has chips behind,
    /// the end of the street with no decisions.
    fn dealt(&self, street: Street, total: [Chips; MAX_SEATS], folded: u16) -> Pending {
        let behind = self.behind(&total, folded);
        if behind.count_ones() <= 1 {
            return self.street_end(street, total, folded);
        }
        let in_hand = self.everyone() & !folded;
        Pending::Decision(State {
            street,
            actor: behind.trailing_zeros() as u8,
            total,
            street_bet: [0; MAX_SEATS],
            folded,
            to_act: behind,
            last_increment: 0,
            raises: 0,
            multiway: in_hand.count_ones() >= 3,
        })
    }
}

#[cfg(test)]
mod tests;
