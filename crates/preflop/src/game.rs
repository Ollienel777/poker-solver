//! The abstracted game the preflop solver plays, and the layout of its information sets.
//!
//! # The game
//!
//! [`Game::new`] builds it from a [`GameConfig`]:
//!
//! - The config's preflop tree ([`PreflopTree`]).
//! - Under each line of it that ends at a flop, a node that deals the flop ([`Node::Flop`]) and
//!   leads into the [`AbstractTree`] of the players who see it, built from the pot and the chips
//!   behind at the flop and the config's `[abstract_postflop]` (DECISIONS D27). The lines with
//!   the same players, pot and stack share one tree, and its rows (D28): it is laid out once,
//!   where the first of them in pre-order reaches it, and the flop node of every later one leads
//!   back to it. Its chance nodes deal the turn and the river.
//! - A line that ends all-in before the flop is a showdown on the five cards of the deal, and
//!   one that ends with a fold is a fold.
//!
//! The solver deals every card of a hand before it walks the game, so a chance node is only a
//! step to its child.
//!
//! # The shared postflop trees
//!
//! A postflop tree knows its players, numbered 0, 1, … in the order they act after the flop,
//! and not which seats they are. The flop node carries what is particular to its line, a
//! [`Line`]: the seats still in, in that order, so that the tree's player `p` is the seat
//! `seats[p]`, and what each seat put in before the flop. A walk that passes a flop node keeps
//! its line below it, and with it turns the actor of a postflop decision into the seat whose
//! cards it plays, and an end of the hand in the tree ([`PostflopTerminal`]: who folded or
//! shows down, and what each player put in since the flop, in the tree's players) into the
//! line's own end in seats ([`Line::terminal`]), which is priced as any other.
//!
//! The players, the pot and the stack are enough to build the tree, and to price it for the
//! players still in: they have all put in the same before the flop (DECISIONS P7), the stack
//! less what each has behind, and the rest of the pot is dead money from the seats that folded.
//! Two lines with one tree have the same dead money, though not from the same seats, so a
//! player still in wins or loses the same at a shared end on either line, while each folded seat
//! loses what it put in on its own.
//!
//! # Information sets
//!
//! - Before the flop a player knows its hand class, one of the 169, and the node, so an
//!   information set is a (class, node) pair.
//! - After the flop a player knows only its bucket on the node's street ([`crate::abstraction`])
//!   and the node of the shared tree, so an information set is a (bucket, node) pair. The class,
//!   the earlier streets' buckets and the preflop line are forgotten, beyond the players, the
//!   pot, the stacks and the actor's place among the players: a row is played by whichever seat
//!   is in that place on the line the walk came by.
//!
//! Each decision node owns one *row* of regrets per class or bucket, as long as its actions, in
//! one array: at a node whose rows start at `r` with `k` actions, the row of class or bucket `h`
//! is `r + h × k .. r + (h + 1) × k`. Nodes and their rows are both in pre-order, a shared tree
//! where its first line reaches it, so a game in which no two flops share a tree, such as the
//! heads-up one, is laid out node for node as it was before trees were shared. A preflop
//! decision also owns rows of strategy sums, laid out the same way in a second array: only the
//! preflop strategy is averaged (DECISIONS P6). There are no maps; a node's index finds its rows.
//!
//! # Payoffs
//!
//! A payoff ([`Game::payoff`]) counts from the start of the hand: a seat's chips at the end
//! less its stack, antes and blinds included. Over all seats the payoffs sum to minus the rake.
//! An end in a postflop tree is priced on the line the walk came by, as [`Line::terminal`]
//! makes it.
//!
//! - The rake on a pot of `pot` chips is `min(cap, percent / 100 × pot)`, in `f64`, as the
//!   postflop solver takes it. With `no_flop_no_drop`, as every config sets it, a hand that
//!   ends with a fold before the flop pays none; without it, it is raked like any other. A
//!   showdown after an all-in before the flop is raked either way, since the board is dealt.
//! - At a fold, the player still in takes the pot. The part of its bet that nobody called comes
//!   back to it and is not raked.
//! - At a showdown, the players still in show their best five of seven cards, and the best
//!   hands split the pot after rake equally. They have all put in the same (DECISIONS P7), so
//!   there is no side pot.
//!
//! # Memory
//!
//! At 8 players the preflop tree ends at about a hundred thousand flops, so the game can need
//! more memory than a machine has. [`GameSize::of`] counts the game from the preflop tree and
//! [`AbstractTree::count`], each distinct postflop tree once, without building it, and
//! [`Game::new`] refuses a game whose estimate ([`GameSize::memory`]) is over the limit before
//! allocating it.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt;

use thiserror::Error;

use pk_core::{HandRank, NUM_CLASSES};
use pk_game::{
    AbstractNode, AbstractOutcome, AbstractSpec, AbstractTree, Chips, GameConfig, NodeCounts,
    PreflopAction, PreflopCounts, PreflopEnd, PreflopNode, PreflopTree, Rake, Street, TreeError,
};

use crate::abstraction::street_index;

/// The most players a table seats.
pub const MAX_SEATS: usize = 9;

/// Where a decision's strategy sums start when it has none: after the flop.
pub const NO_STRATEGY: u64 = u64::MAX;

/// The betting round a decision is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Round {
    Preflop,
    Flop,
    Turn,
    River,
}

impl Round {
    /// The postflop street, or `None` before the flop.
    pub fn street(self) -> Option<Street> {
        match self {
            Round::Preflop => None,
            Round::Flop => Some(Street::Flop),
            Round::Turn => Some(Street::Turn),
            Round::River => Some(Street::River),
        }
    }

    fn of(street: Street) -> Round {
        match street {
            Street::Flop => Round::Flop,
            Street::Turn => Round::Turn,
            Street::River => Round::River,
        }
    }
}

impl fmt::Display for Round {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.street() {
            Some(street) => write!(f, "{street}"),
            None => f.write_str("preflop"),
        }
    }
}

/// A decision node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub round: Round,
    /// Who acts: before the flop a seat, and after it a player of the shared postflop tree, the
    /// seat [`Line::seat`] gives on the line the walk came by.
    pub actor: u8,
    pub actions: u8,
    /// Its children are `Game::children()[first .. first + actions]`, in the order of its
    /// actions.
    pub first: u32,
    /// Where its rows of regrets start.
    pub regrets: u64,
    /// Where its rows of strategy sums start before the flop, and [`NO_STRATEGY`] after it.
    pub strategy: u64,
}

/// A node of the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Node {
    Decision(Decision),
    /// Deals the turn or the river, which the deal already holds: the walk goes on to `child`.
    Chance {
        child: u32,
    },
    /// Deals the flop at the end of a preflop line, which the deal already holds:
    /// `Game::lines()[line]` says which seats see it and what each put in, and the walk goes on
    /// to `child`, the root of the postflop tree the line shares with every line of the same
    /// players, pot and stack.
    Flop {
        line: u32,
        child: u32,
    },
    /// The end of a hand before the flop: `Game::terminals()[index]`, in seats.
    Terminal {
        index: u32,
    },
    /// The end of a hand in a postflop tree: `Game::postflop_terminals()[index]`, in the tree's
    /// players, which [`Line::terminal`] turns into the end of the line the walk came by.
    PostflopTerminal {
        index: u32,
    },
}

/// How a hand ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalKind {
    /// Every other seat folded, and the seat `winner` takes the pot.
    Fold { winner: u8 },
    /// The seats still in show down.
    Showdown,
}

/// The end of a hand, in seats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terminal {
    pub kind: TerminalKind,
    /// Whether the pot is raked: always once the flop is dealt, and before it only without no
    /// flop no drop.
    pub raked: bool,
    /// Bit `s` is set for each seat `s` still in.
    pub in_hand: u16,
    /// The chips each seat put in, antes included; seats past the table's are 0.
    pub put_in: [Chips; MAX_SEATS],
}

/// The end of a hand in a shared postflop tree, in the tree's players: which of them are
/// still in and what each put in since the flop. [`Line::terminal`] makes a line's own end of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostflopTerminal {
    /// A fold's `winner` is a player of the tree.
    pub outcome: AbstractOutcome,
    /// Bit `p` is set for each player `p` still in.
    pub in_hand: u16,
    /// The chips each player put in since the flop; players past the tree's are 0.
    pub put_in: [Chips; MAX_SEATS],
}

/// A preflop line that ends at a flop, as its flop node carries it: who sees the flop and what
/// each seat put in. The module documentation says how a walk uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    /// The seats still in, in the order they act after the flop: the postflop tree's player `p`
    /// is the seat `seats[p]`. Entries from `players` on are 0 and unused.
    pub seats: [u8; MAX_SEATS],
    /// The players who see the flop, the postflop tree's.
    pub players: u8,
    /// The chips each seat put in before the flop, antes included; seats past the table's are 0.
    pub put_in: [Chips; MAX_SEATS],
}

impl Line {
    /// The seat of the postflop tree's player `player` on this line.
    pub fn seat(&self, player: u8) -> u8 {
        debug_assert!(player < self.players, "player {player} of {}", self.players);
        self.seats[player as usize]
    }

    /// The end of the hand on this line at the shared tree's end `end`, in seats: a seat still
    /// in has put in what it put in before the flop and what its player put in since, a seat
    /// that folded before the flop what it put in then, and the pot is raked, as it always is
    /// once the flop is dealt.
    pub fn terminal(&self, end: &PostflopTerminal) -> Terminal {
        let mut put_in = self.put_in;
        let mut in_hand = 0u16;
        for (player, &seat) in self.seats[..self.players as usize].iter().enumerate() {
            put_in[seat as usize] += end.put_in[player];
            if end.in_hand & (1 << player) != 0 {
                in_hand |= 1 << seat;
            }
        }
        let kind = match end.outcome {
            AbstractOutcome::Fold { winner } => TerminalKind::Fold {
                winner: self.seat(winner),
            },
            AbstractOutcome::Showdown => TerminalKind::Showdown,
        };
        Terminal {
            kind,
            raked: true,
            in_hand,
            put_in,
        }
    }
}

/// Why a game was not built.
#[derive(Debug, Error)]
pub enum GameError {
    #[error(transparent)]
    Tree(#[from] TreeError),
    #[error(
        "the abstracted game needs about {} by the estimate, more than the limit of {}",
        bytes(*needed), bytes(*limit)
    )]
    TooLarge { needed: u64, limit: u64 },
}

/// The size of a game, counted without building it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameSize {
    pub seats: usize,
    /// The preflop tree's counts.
    pub preflop: PreflopCounts,
    /// The postflop trees' counts, summed over the distinct trees, each once.
    pub postflop: NodeCounts,
    /// The buckets of the flop, the turn and the river.
    pub buckets: [usize; 3],
    /// Distinct postflop trees: flops with the same players, pot and stack share one.
    pub trees: usize,
    /// Nodes of the game and entries of its children.
    pub nodes: u64,
    pub children: u64,
    /// Ends of the hand before the flop, and in the postflop trees.
    pub terminals: u64,
    pub postflop_terminals: u64,
    /// Lines that end at a flop, one for each flop node.
    pub lines: u64,
    /// Entries of the regrets and of the strategy sums.
    pub regrets: u64,
    pub strategy: u64,
}

/// What a game holds, in bytes, item by item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameMemory {
    /// Regrets, an `i32` each.
    pub regrets: u64,
    /// Strategy sums, an `f64` each.
    pub strategy: u64,
    /// The game's nodes, children, terminals and lines.
    pub nodes: u64,
    /// The preflop tree, kept for the paths of its nodes.
    pub preflop_tree: u64,
}

impl GameMemory {
    pub fn total(&self) -> u64 {
        self.regrets + self.strategy + self.nodes + self.preflop_tree
    }
}

impl fmt::Display for GameMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rows = [
            ("regrets, i32", self.regrets),
            ("strategy sums, f64, preflop", self.strategy),
            ("game nodes and terminals", self.nodes),
            ("preflop tree", self.preflop_tree),
            ("total", self.total()),
        ];
        for (label, value) in rows {
            writeln!(f, "  {label:<32}{:>12}", bytes(value))?;
        }
        Ok(())
    }
}

/// A byte count in decimal units, as the postflop estimate writes them: `3.55 GB`, `613.0 MB`.
pub fn bytes(value: u64) -> String {
    let b = value as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.1} kB", b / 1e3)
    } else {
        format!("{value} B")
    }
}

/// The postflop tree's spec for a flop that `players` see with `pot` in the middle and `stack`
/// behind each.
fn spec(config: &GameConfig, players: usize, pot: Chips, stack: Chips) -> AbstractSpec {
    AbstractSpec {
        players,
        pot,
        stack,
        sizing: config.abstract_postflop.clone(),
        max_nodes: u32::MAX,
    }
}

/// The players, pot and chips behind of a flop that a preflop terminal leads to: the key of the
/// postflop tree it shares with every flop of the same three.
fn flop_of(config: &GameConfig, put_in: &[Chips], in_hand: u16) -> (usize, Chips, Chips) {
    let first = in_hand.trailing_zeros() as usize;
    let pot = put_in.iter().sum();
    (
        in_hand.count_ones() as usize,
        pot,
        config.stack - put_in[first],
    )
}

impl GameSize {
    /// Counts the game of `config` with `buckets` buckets on the flop, turn and river.
    pub fn of(config: &GameConfig, buckets: [usize; 3]) -> Result<GameSize, GameError> {
        let tree = PreflopTree::build(config, PreflopTree::DEFAULT_MAX_NODES)?;
        GameSize::of_tree(config, &tree, buckets)
    }

    fn of_tree(
        config: &GameConfig,
        tree: &PreflopTree,
        buckets: [usize; 3],
    ) -> Result<GameSize, GameError> {
        let preflop = tree.counts();
        // Each distinct tree is counted once, however many flops share it.
        let mut memo: HashMap<(usize, Chips, Chips), NodeCounts> = HashMap::new();
        for node in tree.nodes() {
            let PreflopNode::Terminal {
                end: PreflopEnd::Flop,
                put_in,
                in_hand,
            } = node
            else {
                continue;
            };
            let key = flop_of(config, put_in, *in_hand);
            if let Entry::Vacant(entry) = memo.entry(key) {
                entry.insert(AbstractTree::count(&spec(config, key.0, key.1, key.2))?);
            }
        }
        let mut postflop = NodeCounts::default();
        for counts in memo.values() {
            add_counts(&mut postflop, counts);
        }
        let flops: usize = preflop.flops.iter().sum();
        let mut size = GameSize {
            seats: config.players,
            preflop,
            postflop,
            buckets,
            trees: memo.len(),
            nodes: 0,
            children: 0,
            terminals: 0,
            postflop_terminals: 0,
            lines: flops as u64,
            regrets: 0,
            strategy: 0,
        };
        let streets = [postflop.flop, postflop.turn, postflop.river];
        let player: usize = streets.iter().map(|s| s.player).sum();
        let chance: usize = streets.iter().map(|s| s.chance).sum();
        let ends: usize = streets.iter().map(|s| s.fold + s.showdown).sum();
        size.terminals = (preflop.folds + preflop.all_ins) as u64;
        size.postflop_terminals = ends as u64;
        // A flop node stands where its preflop terminal was, one for each line.
        size.nodes = (preflop.player + flops + player + chance) as u64
            + size.terminals
            + size.postflop_terminals;
        size.children = (preflop.actions + streets.iter().map(|s| s.actions).sum::<usize>()) as u64;
        size.strategy = (NUM_CLASSES * preflop.actions) as u64;
        size.regrets = size.strategy
            + streets
                .iter()
                .zip(buckets)
                .map(|(s, b)| (s.actions * b) as u64)
                .sum::<u64>();
        Ok(size)
    }

    /// What a game of this size holds, item by item, by the sizes of its types.
    pub fn memory(&self) -> GameMemory {
        use std::mem::size_of;
        let preflop_terminals = self.preflop.folds + self.preflop.all_ins;
        let preflop_terminals = preflop_terminals + self.preflop.flops.iter().sum::<usize>();
        // A player node's actions are made with room for 3.
        let player = size_of::<PreflopNode>() + 3 * size_of::<PreflopAction>();
        let terminal = size_of::<PreflopNode>() + self.seats * size_of::<Chips>();
        GameMemory {
            regrets: self.regrets * 4,
            strategy: self.strategy * 8,
            nodes: self.nodes * size_of::<Node>() as u64
                + self.children * 4
                + self.terminals * size_of::<Terminal>() as u64
                + self.postflop_terminals * size_of::<PostflopTerminal>() as u64
                + self.lines * size_of::<Line>() as u64,
            preflop_tree: (self.preflop.player * player
                + self.preflop.actions * size_of::<u32>()
                + preflop_terminals * terminal) as u64,
        }
    }
}

fn add_counts(sum: &mut NodeCounts, more: &NodeCounts) {
    let pairs = [
        (&mut sum.flop, &more.flop),
        (&mut sum.turn, &more.turn),
        (&mut sum.river, &more.river),
    ];
    for (to, from) in pairs {
        to.player += from.player;
        to.actions += from.actions;
        to.chance += from.chance;
        to.fold += from.fold;
        to.showdown += from.showdown;
    }
}

/// The abstracted game. The module documentation describes it.
#[derive(Debug)]
pub struct Game {
    config: GameConfig,
    preflop: PreflopTree,
    nodes: Vec<Node>,
    children: Vec<u32>,
    terminals: Vec<Terminal>,
    postflop_terminals: Vec<PostflopTerminal>,
    lines: Vec<Line>,
    /// Each preflop decision's index in the preflop tree and in the game, in pre-order.
    preflop_decisions: Vec<(u32, u32)>,
    size: GameSize,
}

impl Game {
    /// The index of the root, the first preflop decision.
    pub const ROOT: u32 = 0;

    /// Ten billion bytes, the local limit of DECISIONS D17.
    pub const DEFAULT_MAX_MEMORY: u64 = 10_000_000_000;

    /// Builds the game of `config` with `buckets` buckets on the flop, turn and river. Refuses,
    /// before allocating it, a game whose estimate is over `max_memory` bytes.
    pub fn new(
        config: &GameConfig,
        buckets: [usize; 3],
        max_memory: u64,
    ) -> Result<Game, GameError> {
        let preflop = PreflopTree::build(config, PreflopTree::DEFAULT_MAX_NODES)?;
        let size = GameSize::of_tree(config, &preflop, buckets)?;
        let needed = size.memory().total();
        if needed > max_memory {
            return Err(GameError::TooLarge {
                needed,
                limit: max_memory,
            });
        }
        let mut builder = Builder {
            config,
            buckets,
            nodes: Vec::with_capacity(size.nodes as usize),
            children: Vec::with_capacity(size.children as usize),
            terminals: Vec::with_capacity(size.terminals as usize),
            postflop_terminals: Vec::with_capacity(size.postflop_terminals as usize),
            lines: Vec::with_capacity(size.lines as usize),
            preflop_decisions: Vec::with_capacity(size.preflop.player),
            regrets: 0,
            strategy: 0,
            trees: HashMap::new(),
        };
        builder.preflop(&preflop, PreflopTree::ROOT)?;
        debug_assert_eq!(builder.nodes.len() as u64, size.nodes);
        debug_assert_eq!(builder.children.len() as u64, size.children);
        debug_assert_eq!(builder.terminals.len() as u64, size.terminals);
        debug_assert_eq!(
            builder.postflop_terminals.len() as u64,
            size.postflop_terminals
        );
        debug_assert_eq!(builder.lines.len() as u64, size.lines);
        debug_assert_eq!(builder.trees.len(), size.trees);
        debug_assert_eq!(
            (builder.regrets, builder.strategy),
            (size.regrets, size.strategy)
        );
        let game = Game {
            config: config.clone(),
            preflop,
            nodes: builder.nodes,
            children: builder.children,
            terminals: builder.terminals,
            postflop_terminals: builder.postflop_terminals,
            lines: builder.lines,
            preflop_decisions: builder.preflop_decisions,
            size,
        };
        Ok(game)
    }

    pub fn config(&self) -> &GameConfig {
        &self.config
    }

    /// The preflop tree, whose nodes the preflop decisions are.
    pub fn preflop_tree(&self) -> &PreflopTree {
        &self.preflop
    }

    /// Each preflop decision's index in the preflop tree and in the game, in pre-order.
    pub fn preflop_decisions(&self) -> &[(u32, u32)] {
        &self.preflop_decisions
    }

    pub fn size(&self) -> &GameSize {
        &self.size
    }

    /// The seats at the table.
    pub fn seats(&self) -> usize {
        self.config.players
    }

    /// The buckets on the flop, the turn and the river.
    pub fn buckets(&self) -> [usize; 3] {
        self.size.buckets
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn node(&self, index: u32) -> Node {
        self.nodes[index as usize]
    }

    /// The children of a decision, in the order of its actions.
    pub fn children(&self, decision: &Decision) -> &[u32] {
        let first = decision.first as usize;
        &self.children[first..first + decision.actions as usize]
    }

    pub fn terminals(&self) -> &[Terminal] {
        &self.terminals
    }

    pub fn terminal(&self, index: u32) -> &Terminal {
        &self.terminals[index as usize]
    }

    pub fn postflop_terminals(&self) -> &[PostflopTerminal] {
        &self.postflop_terminals
    }

    pub fn postflop_terminal(&self, index: u32) -> &PostflopTerminal {
        &self.postflop_terminals[index as usize]
    }

    /// The lines that end at a flop, in the pre-order of their flop nodes.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    pub fn line(&self, index: u32) -> &Line {
        &self.lines[index as usize]
    }

    /// The entries of the regrets and of the strategy sums.
    pub fn regrets_len(&self) -> u64 {
        self.size.regrets
    }

    pub fn strategy_len(&self) -> u64 {
        self.size.strategy
    }

    /// The rows a decision has: one per class before the flop and per bucket after it.
    pub fn rows(&self, decision: &Decision) -> usize {
        match decision.round.street() {
            None => NUM_CLASSES,
            Some(street) => self.size.buckets[street_index(street)],
        }
    }

    /// What the game holds, item by item, counted from what it allocated.
    pub fn memory(&self) -> GameMemory {
        self.size.memory()
    }

    /// What `seat` wins or loses at `terminal`, in chips, counted from the start of the hand.
    /// `ranks[s]` is seat `s`'s best five of seven cards, read only at a showdown and only for
    /// the seats still in.
    pub fn payoff(&self, terminal: &Terminal, seat: usize, ranks: &[HandRank]) -> f64 {
        let seats = self.seats();
        let put_in = &terminal.put_in[..seats];
        let pot: Chips = put_in.iter().sum();
        let mine = f64::from(put_in[seat]);
        match terminal.kind {
            TerminalKind::Fold { winner } => {
                let winner = winner as usize;
                if seat != winner {
                    return -mine;
                }
                let called = (0..seats)
                    .filter(|&s| s != winner)
                    .map(|s| put_in[s])
                    .max()
                    .unwrap_or(0)
                    .min(put_in[winner]);
                let uncalled = put_in[winner] - called;
                let counted = f64::from(pot - uncalled);
                let rake = if terminal.raked {
                    rake_on(counted, &self.config.rake)
                } else {
                    0.0
                };
                counted - rake - f64::from(called)
            }
            TerminalKind::Showdown => {
                if terminal.in_hand & (1 << seat) == 0 {
                    return -mine;
                }
                let in_hand = (0..seats).filter(|&s| terminal.in_hand & (1 << s) != 0);
                let best = in_hand
                    .clone()
                    .map(|s| ranks[s])
                    .max()
                    .expect("a showdown has players");
                if ranks[seat] < best {
                    return -mine;
                }
                let winners = in_hand.filter(|&s| ranks[s] == best).count();
                let pot = f64::from(pot);
                let rake = if terminal.raked {
                    rake_on(pot, &self.config.rake)
                } else {
                    0.0
                };
                (pot - rake) / winners as f64 - mine
            }
        }
    }
}

/// The rake on a pot of `pot` chips: `min(cap, percent / 100 × pot)`, as the postflop solver's
/// `rake_on` takes it, computed as `percent × pot / 100`.
pub fn rake_on(pot: f64, rake: &Rake) -> f64 {
    if rake.percent == 0.0 {
        return 0.0;
    }
    (rake.percent * pot / 100.0).min(f64::from(rake.cap))
}

struct Builder<'a> {
    config: &'a GameConfig,
    buckets: [usize; 3],
    nodes: Vec<Node>,
    children: Vec<u32>,
    terminals: Vec<Terminal>,
    postflop_terminals: Vec<PostflopTerminal>,
    lines: Vec<Line>,
    preflop_decisions: Vec<(u32, u32)>,
    /// The next free entries of the regrets and the strategy sums.
    regrets: u64,
    strategy: u64,
    /// The root of each postflop tree laid out so far, by players, pot and stack.
    trees: HashMap<(usize, Chips, Chips), u32>,
}

impl Builder<'_> {
    /// Adds a decision and reserves its children's slots; returns its index.
    fn decision(&mut self, round: Round, actor: u8, actions: usize) -> (u32, u32) {
        let index = self.nodes.len() as u32;
        let first = self.children.len() as u32;
        self.children.extend(std::iter::repeat_n(0, actions));
        let rows = match round.street() {
            None => NUM_CLASSES,
            Some(street) => self.buckets[street_index(street)],
        };
        let regrets = self.regrets;
        self.regrets += (rows * actions) as u64;
        let strategy = if round == Round::Preflop {
            let strategy = self.strategy;
            self.strategy += (rows * actions) as u64;
            strategy
        } else {
            NO_STRATEGY
        };
        self.nodes.push(Node::Decision(Decision {
            round,
            actor,
            actions: u8::try_from(actions).expect("a node has few actions"),
            first,
            regrets,
            strategy,
        }));
        (index, first)
    }

    fn terminal(&mut self, terminal: Terminal) -> u32 {
        let index = self.nodes.len() as u32;
        let slot = self.terminals.len() as u32;
        self.terminals.push(terminal);
        self.nodes.push(Node::Terminal { index: slot });
        index
    }

    /// Adds the preflop subtree at `index` of the preflop tree; returns its root's index.
    fn preflop(&mut self, tree: &PreflopTree, index: u32) -> Result<u32, GameError> {
        match tree.node(index) {
            PreflopNode::Player {
                actor,
                actions,
                children,
            } => {
                let (at, first) = self.decision(Round::Preflop, *actor, actions.len());
                self.preflop_decisions.push((index, at));
                for (slot, &child) in children.iter().enumerate() {
                    let child = self.preflop(tree, child)?;
                    self.children[first as usize + slot] = child;
                }
                Ok(at)
            }
            PreflopNode::Terminal {
                end,
                put_in,
                in_hand,
            } => {
                let mut chips = [0; MAX_SEATS];
                chips[..put_in.len()].copy_from_slice(put_in);
                match end {
                    PreflopEnd::Fold { winner } => Ok(self.terminal(Terminal {
                        kind: TerminalKind::Fold { winner: *winner },
                        raked: !self.config.rake.no_flop_no_drop,
                        in_hand: *in_hand,
                        put_in: chips,
                    })),
                    PreflopEnd::AllIn => Ok(self.terminal(Terminal {
                        kind: TerminalKind::Showdown,
                        raked: true,
                        in_hand: *in_hand,
                        put_in: chips,
                    })),
                    PreflopEnd::Flop => self.flop(chips, *in_hand),
                }
            }
        }
    }

    /// Adds the flop node of a line and, if no line before it has its players, pot and stack,
    /// the postflop tree they share; returns the flop node.
    fn flop(&mut self, put_in: [Chips; MAX_SEATS], in_hand: u16) -> Result<u32, GameError> {
        let seats = self.config.players;
        let key = flop_of(self.config, &put_in[..seats], in_hand);
        // The seats still in, in the order they act after the flop: the tree's players 0, 1, ….
        let mut line = Line {
            seats: [0; MAX_SEATS],
            players: 0,
            put_in,
        };
        for seat in (0..seats).filter(|&s| in_hand & (1 << s) != 0) {
            line.seats[line.players as usize] = seat as u8;
            line.players += 1;
        }
        // One tree serves every player still in, since they have all put in the same and so
        // have the same stack behind (DECISIONS P7).
        debug_assert!(
            line.seats[..line.players as usize]
                .iter()
                .all(|&seat| self.config.stack - put_in[seat as usize] == key.2),
            "the players still in at a flop have put in unequal amounts: {put_in:?}"
        );
        let index = self.nodes.len() as u32;
        let slot = self.lines.len() as u32;
        self.lines.push(line);
        self.nodes.push(Node::Flop {
            line: slot,
            child: 0,
        });
        let child = match self.trees.get(&key) {
            Some(&root) => root,
            None => {
                let tree = AbstractTree::build(spec(self.config, key.0, key.1, key.2))?;
                let root = self.postflop(&tree, AbstractTree::ROOT);
                self.trees.insert(key, root);
                root
            }
        };
        self.nodes[index as usize] = Node::Flop { line: slot, child };
        Ok(index)
    }

    /// Adds the postflop subtree at `index` of `tree`, in the tree's own players; returns its
    /// root's index.
    fn postflop(&mut self, tree: &AbstractTree, index: u32) -> u32 {
        match tree.node(index) {
            AbstractNode::Player {
                street,
                actor,
                actions,
                children,
            } => {
                let round = Round::of(*street);
                let (at, first) = self.decision(round, *actor, actions.len());
                for (slot, &child) in children.iter().enumerate() {
                    let child = self.postflop(tree, child);
                    self.children[first as usize + slot] = child;
                }
                at
            }
            AbstractNode::Chance { child, .. } => {
                let at = self.nodes.len() as u32;
                self.nodes.push(Node::Chance { child: 0 });
                let child = self.postflop(tree, *child);
                self.nodes[at as usize] = Node::Chance { child };
                at
            }
            AbstractNode::Terminal {
                outcome,
                contributions,
                in_hand,
                ..
            } => {
                let mut put_in = [0; MAX_SEATS];
                put_in[..contributions.len()].copy_from_slice(contributions);
                let at = self.nodes.len() as u32;
                let slot = self.postflop_terminals.len() as u32;
                self.postflop_terminals.push(PostflopTerminal {
                    outcome: *outcome,
                    in_hand: *in_hand,
                    put_in,
                });
                self.nodes.push(Node::PostflopTerminal { index: slot });
                at
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
