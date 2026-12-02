//! The N-player preflop betting tree.
//!
//! A [`PreflopTree`] holds every betting line before the flop, from the forced bets to the end
//! of the preflop betting, at a table of 2 to 9 players. It is built from a [`GameConfig`]: its
//! forced bets, the order of action they give and its `[preflop]` sizes. Nothing in it asks
//! whether the game has a straddle or antes: a straddle is one more live blind, which moves the
//! effective blind and who closes the action, and an ante is dead money in every seat's
//! contribution.
//!
//! # Seats and amounts
//!
//! Seats are numbered as [`GameConfig::positions`] lists them, clockwise from the seat left of
//! the button, which is also the order of action after the flop. Amounts are whole chips, with
//! 1bb = 100 chips. A seat's *bet* is the live chips it has put in, its blind included and its
//! ante not; what it has *put in* adds its ante. The *live stack* ([`GameConfig::live_stack`]) is
//! the most a seat can bet, and it is the same for every seat (DECISIONS P7).
//!
//! # Actions
//!
//! Players act in [`GameConfig::preflop_order`]. The *bet faced* is the largest bet at the
//! table, which is the effective blind ([`GameConfig::effective_blind`]) until someone raises.
//!
//! With a bet to face, a player folds, may call, and may raise; with none, which is the closer
//! with the option or a blind whose bet has been matched, a player checks or raises. A call puts
//! the player's bet at the bet faced. Before anyone raises, only a player who posted a live blind
//! smaller than the effective blind may call, and only with `limps = "blinds"`: that call is a
//! complete, and its poster a *limper* (DECISIONS D26). Every other player facing only the blinds
//! folds or raises.
//!
//! A player has at most one raise, sized by how many raises came before it:
//!
//! - **The open**, the first raise, goes to `open` × the effective blind, or `open_sb` × from
//!   the SB. With limpers, it goes to (`open` + `iso_per_limper` × limpers) × the effective
//!   blind instead, from any seat. Heads-up no seat is the SB, so the button, which posts the
//!   small blind, opens with `open`.
//! - **The 3-bet**, the second, goes to `threebet_ip` × the raise faced if the player acts after
//!   the opener once the flop is dealt, and to `threebet_oop` × otherwise.
//! - **Every later raise** goes to `fourbet` × the raise faced.
//!
//! Then, as after the flop ([`crate::tree`]), through [`rules::raises`]:
//!
//! - A raise is rounded to whole chips by [`rules::round_chips`] and lifted to the minimum raise
//!   if smaller: the bet faced plus the last raise increment, where the effective blind counts as
//!   the first increment. Facing a 1bb big blind the minimum raise is to 2bb.
//! - A raise that would use every chip the player has, or leave the player with more than
//!   `allin_threshold` × the live stack bet, becomes all-in. A player who cannot make a full
//!   minimum raise can still raise all-in, since every size then converts.
//! - After `max_raises` raises, the open the first, a player facing a raise may only fold or
//!   call. A player who cannot put in more than the bet faced may only fold or call too.
//!
//! The actions at a node are in this order: fold or check, then call, then the raise. A raise
//! is labelled by the size it came from, `r2.5` for an open of 2.5 effective blinds, `r4` for a
//! 3-bet to 4 times the open, or `a` once it became all-in.
//!
//! # How the betting ends
//!
//! - When every player but one has folded, the hand is over and that player wins the pot:
//!   [`PreflopEnd::Fold`].
//! - When every player still in has acted since the last raise and matched the bet faced, or is
//!   all-in, the betting is over. If at most one of them has chips behind, the board is dealt to
//!   a showdown with no more betting: [`PreflopEnd::AllIn`]. Otherwise they see the flop, and the
//!   postflop betting follows: [`PreflopEnd::Flop`].
//!
//! Live stacks are equal, so a player who calls an all-in is all-in too. The builder does not
//! rely on it.
//!
//! # Layout
//!
//! The tree is an arena of [`PreflopNode`]s addressed by `u32` index, in depth-first pre-order
//! from the root at [`PreflopTree::ROOT`], as [`crate::tree`] lays out a postflop tree: every
//! subtree takes a contiguous range of indices.
//!
//! # Node paths
//!
//! A node is named by its *path*: the actions from the root to it, oldest first, each written as
//! the actor's position and the action's token, separated by commas, such as
//! `UTG f, UTG1 f, LJ f, HJ f, CO f, BTN r2.5, SB f, BB c`. That is a range file's `line`.
//! [`PreflopTree::path`] writes a node's path with every action, folds included, and
//! [`PreflopTree::find`] reads one in which folds may be left out: a player whose turn comes
//! before the next position named folds, as long as folding is one of its actions.
//!
//! # Size
//!
//! Every raise adds at least one chip and no player can bet more than the live stack, so every
//! line ends. The tree can still be large at a full table, so [`PreflopTree::build`] refuses one
//! of more than `max_nodes` nodes with [`TreeError::TooLarge`], as the postflop builder does.

use std::fmt;

use crate::config::{Chips, GameConfig, Limps};
use crate::position::Position;
use crate::rules::{self, Stake};
use crate::tree::TreeError;

/// The most players a table seats.
const MAX_SEATS: usize = 9;

/// An action before the flop. Amounts are the actor's bet after the action.
///
/// `Display` prints the token that names it in a path: `f`, `x`, `c`, `r2.5` (a raise from the
/// size 2.5) or `a`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PreflopAction {
    Fold,
    Check,
    /// A call of the bet faced, which before any raise is a blind's complete.
    Call,
    /// A raise from the size `size`: a multiple of the effective blind for the open, and of the
    /// raise faced for every later raise.
    Raise {
        to: Chips,
        size: f64,
    },
    /// A raise of every chip the actor has left.
    AllIn {
        to: Chips,
    },
}

impl PreflopAction {
    /// The actor's bet after a raise or all-in. `None` for the other actions.
    pub fn to(self) -> Option<Chips> {
        match self {
            PreflopAction::Raise { to, .. } | PreflopAction::AllIn { to } => Some(to),
            PreflopAction::Fold | PreflopAction::Check | PreflopAction::Call => None,
        }
    }
}

impl fmt::Display for PreflopAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // As in `tree::Action`: six decimal places keep 2.3 from printing with a rounding tail.
        let short = |x: f64| (x * 1e6).round() / 1e6;
        match *self {
            PreflopAction::Fold => f.write_str("f"),
            PreflopAction::Check => f.write_str("x"),
            PreflopAction::Call => f.write_str("c"),
            PreflopAction::Raise { size, .. } => write!(f, "r{}", short(size)),
            PreflopAction::AllIn { .. } => f.write_str("a"),
        }
    }
}

/// How the preflop betting ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreflopEnd {
    /// Every other player folded, and the seat `winner` takes the pot.
    Fold { winner: u8 },
    /// The players still in are all-in, or all but one, which has matched them: the board is
    /// dealt to a showdown with no more betting.
    AllIn,
    /// Two or more players still in have chips behind, and the postflop betting follows.
    Flop,
}

/// A node of the tree.
#[derive(Debug, Clone, PartialEq)]
pub enum PreflopNode {
    /// A decision by the seat `actor`. `children[i]` is the node that `actions[i]` leads to.
    Player {
        actor: u8,
        actions: Vec<PreflopAction>,
        children: Vec<u32>,
    },
    /// The end of the preflop betting. `put_in` holds the chips each seat has put into the pot,
    /// antes included, so the pot is their sum. Bit `s` of `in_hand` is set for each seat `s`
    /// that has not folded.
    Terminal {
        end: PreflopEnd,
        put_in: Vec<Chips>,
        in_hand: u16,
    },
}

impl PreflopNode {
    /// The node's children: one per action at a player node and none at a terminal.
    pub fn children(&self) -> &[u32] {
        match self {
            PreflopNode::Player { children, .. } => children,
            PreflopNode::Terminal { .. } => &[],
        }
    }
}

/// Node counts, for the memory estimate and the issue's report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PreflopCounts {
    /// Player nodes.
    pub player: usize,
    /// Actions summed over the player nodes.
    pub actions: usize,
    /// Terminals where every player but one folded.
    pub folds: usize,
    /// Terminals where the board runs out to a showdown.
    pub all_ins: usize,
    /// Terminals that go on to the flop, by how many players see it: `flops[n]` for `n`.
    pub flops: [usize; MAX_SEATS + 1],
}

impl PreflopCounts {
    /// Every node in the tree.
    pub fn nodes(&self) -> usize {
        self.player + self.folds + self.all_ins + self.flops.iter().sum::<usize>()
    }
}

/// Why a path does not lead to a node: see [`PreflopTree::find`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflopPathError {
    /// An item that is not a position and a token, such as `BTN r2.5`.
    Malformed { item: String },
    /// An item whose position is not at the table.
    NoSeat { item: String },
    /// An item that comes after the end of the preflop betting.
    HandOver { item: String },
    /// An item whose position has folded.
    Folded { item: String },
    /// An item whose turn would need `actor`, which cannot fold, to fold first.
    NotToAct { item: String, actor: Position },
    /// An item whose token is not an action of its position there. `actions` are the tokens
    /// that are.
    NoAction { item: String, actions: Vec<String> },
}

impl fmt::Display for PreflopPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreflopPathError::Malformed { item } => write!(
                f,
                "`{item}` is not a position and an action, such as `BTN r2.5`"
            ),
            PreflopPathError::NoSeat { item } => {
                write!(f, "`{item}` names a position that is not at this table")
            }
            PreflopPathError::HandOver { item } => {
                write!(f, "`{item}` comes after the end of the preflop betting")
            }
            PreflopPathError::Folded { item } => {
                write!(f, "`{item}` comes after its position has folded")
            }
            PreflopPathError::NotToAct { item, actor } => write!(
                f,
                "`{item}` cannot be reached: {actor} is to act before it and cannot fold"
            ),
            PreflopPathError::NoAction { item, actions } => {
                let actions: Vec<String> = actions.iter().map(|a| format!("`{a}`")).collect();
                write!(
                    f,
                    "`{item}` is not an action there; the actions are {}",
                    actions.join(", ")
                )
            }
        }
    }
}

impl std::error::Error for PreflopPathError {}

/// The preflop betting tree of a config. The module documentation states its rules.
#[derive(Debug, Clone, PartialEq)]
pub struct PreflopTree {
    positions: &'static [Position],
    nodes: Vec<PreflopNode>,
}

impl PreflopTree {
    /// The index of the root.
    pub const ROOT: u32 = 0;

    /// Ten million nodes, about 1.5 GB with their actions.
    pub const DEFAULT_MAX_NODES: u32 = 10_000_000;

    /// Builds the tree of `config`. Fails if it would have more than `max_nodes` nodes.
    pub fn build(config: &GameConfig, max_nodes: u32) -> Result<PreflopTree, TreeError> {
        if max_nodes == 0 {
            return Err(TreeError::Invalid {
                field: "max_nodes".to_string(),
                reason: "is 0; a tree has at least its root".to_string(),
            });
        }
        let nodes = Builder::new(config).build(max_nodes)?;
        Ok(PreflopTree {
            positions: config.positions(),
            nodes,
        })
    }

    /// The positions of the seats, by seat number.
    pub fn positions(&self) -> &'static [Position] {
        self.positions
    }

    /// Every node, in pre-order from the root.
    pub fn nodes(&self) -> &[PreflopNode] {
        &self.nodes
    }

    pub fn node(&self, index: u32) -> &PreflopNode {
        &self.nodes[index as usize]
    }

    /// Node counts.
    pub fn counts(&self) -> PreflopCounts {
        let mut counts = PreflopCounts::default();
        for node in &self.nodes {
            match node {
                PreflopNode::Player { actions, .. } => {
                    counts.player += 1;
                    counts.actions += actions.len();
                }
                PreflopNode::Terminal { end, in_hand, .. } => match end {
                    PreflopEnd::Fold { .. } => counts.folds += 1,
                    PreflopEnd::AllIn => counts.all_ins += 1,
                    PreflopEnd::Flop => counts.flops[in_hand.count_ones() as usize] += 1,
                },
            }
        }
        counts
    }

    /// The path from the root to a node, every action written out, folds included, as the
    /// [module documentation](self#node-paths) describes. The root's path is empty.
    pub fn path(&self, index: u32) -> String {
        assert!(
            (index as usize) < self.nodes.len(),
            "node {index} is past the last node"
        );
        let mut items: Vec<String> = Vec::new();
        let (mut at, mut end) = (PreflopTree::ROOT, self.nodes.len() as u32);
        while at != index {
            let PreflopNode::Player {
                actor,
                actions,
                children,
            } = self.node(at)
            else {
                unreachable!("a node inside a subtree is below a player node");
            };
            // Each child's subtree runs to the next child, the last child's to the parent's end.
            let slot = children
                .iter()
                .rposition(|&child| child <= index)
                .expect("the first child follows its parent");
            if slot + 1 < children.len() {
                end = children[slot + 1];
            }
            items.push(format!(
                "{} {}",
                self.positions[*actor as usize], actions[slot]
            ));
            at = children[slot];
            debug_assert!(index < end);
        }
        items.join(", ")
    }

    /// The node that `path` leads to from the root: items `POSITION TOKEN` separated by commas,
    /// as the [module documentation](self#node-paths) describes, in which folds may be left
    /// out. Positions are read in any case, and `""` is the root.
    pub fn find(&self, path: &str) -> Result<u32, PreflopPathError> {
        let mut at = PreflopTree::ROOT;
        let mut folded = 0u16;
        for item in path.split(',').map(str::trim) {
            if item.is_empty() && path.trim().is_empty() {
                break;
            }
            let words: Vec<&str> = item.split_whitespace().collect();
            let [position, token] = words[..] else {
                return Err(PreflopPathError::Malformed {
                    item: item.to_string(),
                });
            };
            let seat = position
                .parse::<Position>()
                .ok()
                .and_then(|position| self.positions.iter().position(|&p| p == position))
                .ok_or_else(|| PreflopPathError::NoSeat {
                    item: item.to_string(),
                })?;
            if folded & (1 << seat) != 0 {
                return Err(PreflopPathError::Folded {
                    item: item.to_string(),
                });
            }
            loop {
                let PreflopNode::Player {
                    actor,
                    actions,
                    children,
                } = self.node(at)
                else {
                    return Err(PreflopPathError::HandOver {
                        item: item.to_string(),
                    });
                };
                let actor = *actor as usize;
                if actor == seat {
                    let slot = actions
                        .iter()
                        .position(|action| action.to_string() == token)
                        .ok_or_else(|| PreflopPathError::NoAction {
                            item: item.to_string(),
                            actions: actions.iter().map(PreflopAction::to_string).collect(),
                        })?;
                    if actions[slot] == PreflopAction::Fold {
                        folded |= 1 << seat;
                    }
                    at = children[slot];
                    break;
                }
                // Someone else is to act first, and folds if folding is one of its actions.
                let Some(slot) = actions.iter().position(|&a| a == PreflopAction::Fold) else {
                    return Err(PreflopPathError::NotToAct {
                        item: item.to_string(),
                        actor: self.positions[actor],
                    });
                };
                folded |= 1 << actor;
                at = children[slot];
            }
        }
        Ok(at)
    }
}

/// The betting so far, at a decision.
#[derive(Debug, Clone, Copy)]
struct State {
    actor: u8,
    /// Each seat's bet: its live chips put in, blind included.
    bet: [Chips; MAX_SEATS],
    /// Bits of the seats that have folded, that are all-in, and that must still act before the
    /// betting can end.
    folded: u16,
    all_in: u16,
    to_act: u16,
    /// The last raise increment; the effective blind before anyone raises.
    last_increment: Chips,
    raises: u32,
    /// Blinds that completed before anyone raised.
    limpers: u32,
    /// The seat of the last raise, once there is one.
    aggressor: u8,
}

/// A node the builder has still to make.
enum Pending {
    Decision(State),
    Terminal { end: PreflopEnd, state: State },
}

struct Builder<'a> {
    config: &'a GameConfig,
    seats: usize,
    /// Seats in the order they act before the flop.
    order: Vec<u8>,
    effective_blind: Chips,
    live_stack: Chips,
    /// The most a player may have bet after a raise that is not all-in.
    limit: Chips,
    blinds: [Chips; MAX_SEATS],
    antes: [Chips; MAX_SEATS],
    /// The SB's seat, if the table has one.
    small_blind: Option<u8>,
}

impl<'a> Builder<'a> {
    fn new(config: &'a GameConfig) -> Builder<'a> {
        let positions = config.positions();
        let seat_of = |position: Position| {
            positions
                .iter()
                .position(|&p| p == position)
                .map(|seat| seat as u8)
        };
        let mut blinds = [0; MAX_SEATS];
        let mut antes = [0; MAX_SEATS];
        for (seat, &position) in positions.iter().enumerate() {
            blinds[seat] = config.blind(position);
            antes[seat] = config.ante(position);
        }
        let live_stack = config.live_stack();
        Builder {
            config,
            seats: positions.len(),
            order: config
                .preflop_order()
                .into_iter()
                .map(|position| seat_of(position).expect("every position has a seat"))
                .collect(),
            effective_blind: config.effective_blind(),
            live_stack,
            limit: rules::commit_limit(live_stack, config.preflop.allin_threshold),
            blinds,
            antes,
            small_blind: seat_of(Position::Sb),
        }
    }

    fn everyone(&self) -> u16 {
        (1u16 << self.seats) - 1
    }

    fn root(&self) -> State {
        State {
            actor: self.order[0],
            bet: self.blinds,
            folded: 0,
            all_in: 0,
            to_act: self.everyone(),
            last_increment: self.effective_blind,
            raises: 0,
            limpers: 0,
            aggressor: 0,
        }
    }

    /// Builds the nodes in pre-order with an explicit stack, as the postflop builder does, and
    /// stops once the nodes made plus the nodes waiting pass `max_nodes`.
    fn build(&self, max_nodes: u32) -> Result<Vec<PreflopNode>, TreeError> {
        let mut nodes: Vec<PreflopNode> = Vec::new();
        let mut work: Vec<(Pending, Option<(u32, usize)>)> =
            vec![(Pending::Decision(self.root()), None)];
        while let Some((pending, parent)) = work.pop() {
            let index = u32::try_from(nodes.len()).expect("the node limit is a u32");
            if let Some((parent, slot)) = parent {
                match &mut nodes[parent as usize] {
                    PreflopNode::Player { children, .. } => children[slot] = index,
                    PreflopNode::Terminal { .. } => unreachable!("a terminal has no children"),
                }
            }
            match pending {
                Pending::Decision(state) => {
                    let actions = self.actions(&state);
                    for (slot, &action) in actions.iter().enumerate().rev() {
                        work.push((self.after(&state, action), Some((index, slot))));
                    }
                    nodes.push(PreflopNode::Player {
                        actor: state.actor,
                        children: vec![0; actions.len()],
                        actions,
                    });
                }
                Pending::Terminal { end, state } => nodes.push(PreflopNode::Terminal {
                    end,
                    put_in: (0..self.seats)
                        .map(|seat| self.antes[seat] + state.bet[seat])
                        .collect(),
                    in_hand: self.everyone() & !state.folded,
                }),
            }
            if nodes.len() + work.len() > max_nodes as usize {
                return Err(TreeError::TooLarge { limit: max_nodes });
            }
        }
        Ok(nodes)
    }

    /// The actions at a decision, in the documented order.
    fn actions(&self, state: &State) -> Vec<PreflopAction> {
        let me = state.actor as usize;
        let preflop = &self.config.preflop;
        let faced = state.bet[..self.seats].iter().copied().max().unwrap_or(0);
        let own = state.bet[me];
        let mut actions = Vec::with_capacity(3);
        if faced == own {
            actions.push(PreflopAction::Check);
        } else {
            actions.push(PreflopAction::Fold);
            let completes = preflop.limps == Limps::Blinds
                && self.blinds[me] > 0
                && self.blinds[me] < self.effective_blind;
            if state.raises > 0 || completes {
                actions.push(PreflopAction::Call);
            }
        }
        if rules::under_raise_cap(state.raises, preflop.max_raises) {
            let size = match state.raises {
                0 if state.limpers > 0 => {
                    preflop.open + preflop.iso_per_limper * f64::from(state.limpers)
                }
                0 if self.small_blind == Some(state.actor) => preflop.open_sb,
                0 => preflop.open,
                // Seats are in postflop order, so a later seat acts after the opener.
                1 if state.actor > state.aggressor => preflop.threebet_ip,
                1 => preflop.threebet_oop,
                _ => preflop.fourbet,
            };
            let actor = Stake {
                street: own,
                total: own,
                behind: self.live_stack - own,
            };
            let raises = rules::raises(
                faced,
                state.last_increment,
                &[size],
                false,
                actor,
                self.limit,
            );
            actions.extend(raises.into_iter().map(|wager| match wager.size {
                Some(size) => PreflopAction::Raise { to: wager.to, size },
                None => PreflopAction::AllIn { to: wager.to },
            }));
        }
        actions
    }

    /// The node that `action` at `state` leads to.
    fn after(&self, state: &State, action: PreflopAction) -> Pending {
        let me = state.actor as usize;
        let bit = 1u16 << me;
        let faced = state.bet[..self.seats].iter().copied().max().unwrap_or(0);
        let mut next = *state;
        next.to_act &= !bit;
        match action {
            PreflopAction::Fold => {
                next.folded |= bit;
                let in_hand = self.everyone() & !next.folded;
                if in_hand.count_ones() == 1 {
                    let winner = in_hand.trailing_zeros() as u8;
                    return Pending::Terminal {
                        end: PreflopEnd::Fold { winner },
                        state: next,
                    };
                }
            }
            PreflopAction::Check => {}
            PreflopAction::Call => {
                next.bet[me] = faced;
                if state.raises == 0 {
                    next.limpers += 1;
                }
            }
            PreflopAction::Raise { to, .. } | PreflopAction::AllIn { to } => {
                next.bet[me] = to;
                next.last_increment = rules::next_increment(faced, to, state.last_increment);
                next.raises += 1;
                next.aggressor = state.actor;
                next.to_act = self.everyone() & !next.folded & !next.all_in & !bit;
            }
        }
        if next.bet[me] == self.live_stack {
            next.all_in |= bit;
        }
        match self.next_actor(&next) {
            Some(actor) => Pending::Decision(State { actor, ..next }),
            None => {
                let behind = self.everyone() & !next.folded & !next.all_in;
                let end = if behind.count_ones() <= 1 {
                    PreflopEnd::AllIn
                } else {
                    PreflopEnd::Flop
                };
                Pending::Terminal { end, state: next }
            }
        }
    }

    /// The next seat after the actor, in the order of action, that must still act.
    fn next_actor(&self, state: &State) -> Option<u8> {
        let from = self
            .order
            .iter()
            .position(|&seat| seat == state.actor)
            .expect("the actor has a seat");
        (1..=self.seats)
            .map(|step| self.order[(from + step) % self.seats])
            .find(|&seat| state.to_act & (1 << seat) != 0)
    }
}

#[cfg(test)]
mod tests;
