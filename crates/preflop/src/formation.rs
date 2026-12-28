//! Formations: the preflop lines that reach a heads-up flop, their names, and the ranges a
//! preflop strategy brings to each, as range files for the postflop solver (ARCHITECTURE,
//! Output; DECISIONS P113).
//!
//! # Naming
//!
//! [`formations`] lists every terminal of the preflop tree that goes to the flop with exactly
//! two players, in the tree's pre-order, from the tree alone. Each is named
//! `<last aggressor>_vs_<caller>_<pot>`, where the pot counts the raises on the line, all-ins
//! included: 1 is `SRP`, 2 is `3BP` and 3 is `4BP`. A line with no raise is limped, and is named
//! `<oop>_vs_<ip>_LP`, the player first to act after the flop first. A line of more raises has no
//! name and is refused ([`FormationError::PastFourBet`]): configs A to D stop at the 4-bet
//! (DECISIONS D28). Seats are named by [`GameConfig::positions`], so a straddle or an ante only
//! moves the forced bets and nothing here asks about either.
//!
//! The last aggressor is always one of the two players: a raiser who folds does so facing a
//! later raise.
//!
//! Many lines share a name: at 3 seats `BTN r2.5, SB c, BB r4, BTN f, SB c` and
//! `BTN f, SB r3, BB r3, SB c` are both `BB_vs_SB_3BP`, with different pots. Each gets a file of
//! its own (DECISIONS P113). The bare name goes to the *clean* line, the one on which every
//! other seat folded having put in only its forced bets; if no line of the name is clean, it
//! goes to the first in pre-order, and if several are, to the first of those. The others take
//! `_2`, `_3`, … in pre-order. A file's `line` says which line it is.
//!
//! # Ranges
//!
//! [`reach_from`] reads a strategy file a decision at a time ([`crate::export`]), against the
//! tree it was solved on, and gives each formation every seat's range at its flop: for each hand
//! class, the product of that seat's own probabilities of the actions it took on the line, in
//! the line's order, in `f64`. There is no card removal between seats, as in
//! [`crate::export::distance`]. The range file's weight of each combo is that number as the
//! nearest `f32`, with no rounding and no minimum ([`Formation::range_file`]).
//!
//! A line is *reached* if every seat's range at its end holds some hand, and both players'
//! ranges hold one as `f32`; [`Reach::reach`] is the product over the seats of the share of the
//! 1,326 combos each range holds, the line's probability with card removal left out. An unreached
//! line has no range file.
//!
//! The export is a pure function of the strategy file and the config.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;

use thiserror::Error;

use pk_core::{HandClass, NUM_CLASSES, Range};
use pk_game::{
    Chips, GameConfig, PlayerRange, Position, PreflopAction, PreflopEnd, PreflopNode, PreflopTree,
    RangeFile,
};

use crate::checkpoint;
use crate::export::{self, GameIdentity, NodeStrategy, StrategyError, StrategyFile};

/// How many raises came before the flop, as a formation's name gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PotKind {
    /// No raise: `LP`.
    Limped,
    /// One raise: `SRP`.
    Single,
    /// Two: `3BP`.
    ThreeBet,
    /// Three: `4BP`.
    FourBet,
}

impl PotKind {
    /// The kind of a pot of `raises` raises, all-ins included, if it has a name.
    pub fn of(raises: u32) -> Option<PotKind> {
        match raises {
            0 => Some(PotKind::Limped),
            1 => Some(PotKind::Single),
            2 => Some(PotKind::ThreeBet),
            3 => Some(PotKind::FourBet),
            _ => None,
        }
    }

    /// The suffix of the name: `LP`, `SRP`, `3BP` or `4BP`.
    pub fn suffix(self) -> &'static str {
        match self {
            PotKind::Limped => "LP",
            PotKind::Single => "SRP",
            PotKind::ThreeBet => "3BP",
            PotKind::FourBet => "4BP",
        }
    }
}

impl fmt::Display for PotKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.suffix())
    }
}

/// A preflop line that reaches a heads-up flop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Formation {
    /// The file's name: the base name, with `_2`, `_3`, … for every line of that name but one.
    pub name: String,
    /// `<last aggressor>_vs_<caller>_<pot>`, or `<oop>_vs_<ip>_LP`.
    pub base: String,
    pub kind: PotKind,
    /// The preflop tree's terminal it ends at.
    pub terminal: u32,
    /// Its path, every action written out, folds included.
    pub line: String,
    /// The seat first to act after the flop, and the one last to act.
    pub oop: u8,
    pub ip: u8,
    pub oop_position: Position,
    pub ip_position: Position,
    /// The pot at the flop, antes and folded blinds included.
    pub pot: Chips,
    /// What each player has left to bet.
    pub effective_stack: Chips,
    /// Every other seat folded having put in only its forced bets.
    pub clean: bool,
}

#[derive(Debug, Error)]
pub enum FormationError {
    #[error(
        "`{line}` reaches a heads-up flop after {raises} raises, and formations are named only \
         up to the 4-bet (SRP, 3BP, 4BP)"
    )]
    PastFourBet { line: String, raises: u32 },
    #[error("the strategy file is not of this config's preflop tree: {reason}")]
    Mismatch { reason: String },
    #[error(
        "the strategy file is of another game than config {name}: it records config hash \
         {file:016x} and config {name}'s is {config:016x}, so the stacks, forced bets, rake, or \
         preflop or abstract postflop sizes differ"
    )]
    OtherGame {
        name: String,
        file: u64,
        config: u64,
    },
    #[error(transparent)]
    Strategy(#[from] StrategyError),
}

/// The state of the line to a node: the raises on it and the seat that made the last.
#[derive(Clone, Copy)]
struct Betting {
    raises: u32,
    aggressor: Option<u8>,
}

/// Every line of `tree`, the preflop tree of `config`, that reaches a heads-up flop, in the
/// tree's pre-order, named as the [module documentation](self#naming) says.
pub fn formations(
    config: &GameConfig,
    tree: &PreflopTree,
) -> Result<Vec<Formation>, FormationError> {
    let positions = tree.positions();
    let forced: Vec<Chips> = positions
        .iter()
        .map(|&position| config.blind(position) + config.ante(position))
        .collect();
    let live = config.live_stack();

    let mut found: Vec<Formation> = Vec::new();
    // Depth first, children pushed last first, so that nodes come off in pre-order.
    let mut stack = vec![(
        PreflopTree::ROOT,
        Betting {
            raises: 0,
            aggressor: None,
        },
    )];
    while let Some((index, betting)) = stack.pop() {
        match tree.node(index) {
            PreflopNode::Player {
                actor,
                actions,
                children,
            } => {
                for (action, &child) in actions.iter().zip(children).rev() {
                    let next = match action {
                        PreflopAction::Raise { .. } | PreflopAction::AllIn { .. } => Betting {
                            raises: betting.raises + 1,
                            aggressor: Some(*actor),
                        },
                        _ => betting,
                    };
                    stack.push((child, next));
                }
            }
            PreflopNode::Terminal {
                end: PreflopEnd::Flop,
                put_in,
                in_hand,
            } if in_hand.count_ones() == 2 => {
                let line = tree.path(index);
                let kind =
                    PotKind::of(betting.raises).ok_or_else(|| FormationError::PastFourBet {
                        line: line.clone(),
                        raises: betting.raises,
                    })?;
                // Seats are numbered in the order of action after the flop.
                let oop = in_hand.trailing_zeros() as u8;
                let ip = (15 - in_hand.leading_zeros()) as u8;
                let name = |seat: u8| positions[seat as usize].name();
                let base = match betting.aggressor {
                    None => format!("{}_vs_{}_{kind}", name(oop), name(ip)),
                    Some(aggressor) => {
                        let caller = if aggressor == oop { ip } else { oop };
                        debug_assert!(aggressor == oop || aggressor == ip);
                        format!("{}_vs_{}_{kind}", name(aggressor), name(caller))
                    }
                };
                let clean = (0..positions.len())
                    .filter(|&seat| in_hand & (1 << seat) == 0)
                    .all(|seat| put_in[seat] == forced[seat]);
                let bet = put_in[oop as usize] - config.ante(positions[oop as usize]);
                debug_assert_eq!(
                    put_in[oop as usize], put_in[ip as usize],
                    "both players have matched the bet"
                );
                found.push(Formation {
                    name: String::new(),
                    base,
                    kind,
                    terminal: index,
                    line,
                    oop,
                    ip,
                    oop_position: positions[oop as usize],
                    ip_position: positions[ip as usize],
                    pot: put_in.iter().sum(),
                    effective_stack: live - bet,
                    clean,
                });
            }
            PreflopNode::Terminal { .. } => {}
        }
    }

    name_all(&mut found);
    Ok(found)
}

/// Names each of `found`, in pre-order: the bare name to the first clean line of each base
/// name, else to its first line, and the rest numbered from 2 in pre-order.
fn name_all(found: &mut [Formation]) {
    let mut bare: HashMap<String, usize> = HashMap::new();
    for (at, formation) in found.iter().enumerate() {
        match bare.get(&formation.base) {
            None => {
                bare.insert(formation.base.clone(), at);
            }
            Some(&first) if !found[first].clean && formation.clean => {
                bare.insert(formation.base.clone(), at);
            }
            Some(_) => {}
        }
    }
    let mut next: HashMap<String, usize> = HashMap::new();
    for (at, formation) in found.iter_mut().enumerate() {
        let base = formation.base.clone();
        formation.name = if bare[&base] == at {
            base
        } else {
            let number = next.entry(base.clone()).or_insert(1);
            *number += 1;
            format!("{base}_{number}")
        };
    }
}

/// What a strategy brings to one formation's flop.
#[derive(Debug, Clone, PartialEq)]
pub struct Reach {
    /// Each seat's range at the flop, by seat: for each hand class in [`HandClass::index`]'s
    /// order, the product of the seat's own probabilities of the actions it took on the line.
    pub ranges: Vec<[f64; NUM_CLASSES]>,
    /// The product over the seats of the share of the 1,326 combos each range holds.
    pub reach: f64,
}

impl Reach {
    /// Whether the line is reached: see the [module documentation](self#ranges).
    pub fn reached(&self, formation: &Formation) -> bool {
        self.ranges
            .iter()
            .all(|range| range.iter().any(|&weight| weight > 0.0))
            && !self.range(formation.oop).is_empty()
            && !self.range(formation.ip).is_empty()
    }

    /// A seat's range as a [`Range`]: every combo of a class at the class's weight as `f32`.
    pub fn range(&self, seat: u8) -> Range {
        let mut range = Range::empty();
        for (class, &weight) in self.ranges[seat as usize].iter().enumerate() {
            range.set_class(HandClass::from_index(class), weight as f32);
        }
        range
    }
}

/// The strategy behind an export, as a range file's `source` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub file: String,
    pub iterations: u64,
    pub seed: u64,
    /// The game the file records, checked against the config's; `None` for a file written
    /// before strategy files recorded it, whose game is checked only by its preflop tree.
    pub game: Option<GameIdentity>,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "exported from {}, {} iterations, seed {}",
            self.file, self.iterations, self.seed
        )
    }
}

impl Formation {
    /// The formation's range file for the strategy that brought `reach`, if the line is
    /// reached. `config` is written as the config's name in lower case, `a` for config A, as
    /// `configs/<name>.toml` names it.
    pub fn range_file(
        &self,
        config: &GameConfig,
        reach: &Reach,
        source: &Source,
    ) -> Option<RangeFile> {
        reach.reached(self).then(|| RangeFile {
            config: config.name.to_ascii_lowercase(),
            formation: self.name.clone(),
            line: self.line.clone(),
            pot: self.pot,
            effective_stack: self.effective_stack,
            source: source.to_string(),
            oop: PlayerRange {
                position: self.oop_position,
                range: reach.range(self.oop),
            },
            ip: PlayerRange {
                position: self.ip_position,
                range: reach.range(self.ip),
            },
        })
    }
}

/// A decision of the tree whose subtree may still be to come.
struct Frame {
    index: u32,
    actor: u8,
    ranges: Vec<[f64; NUM_CLASSES]>,
    /// The actor's range after each of its actions.
    after: Vec<[f64; NUM_CLASSES]>,
}

/// The walk of the tree in pre-order that a strategy's decisions drive, one at a time.
struct Walker<'t> {
    tree: &'t PreflopTree,
    /// Each node's parent and the slot it is of the parent's children.
    parent: Vec<(u32, usize)>,
    /// For each node, the formation that ends there, if one is wanted.
    wanted: BTreeMap<u32, usize>,
    stack: Vec<Frame>,
    /// The next node of the tree, in pre-order.
    next: u32,
    decisions: usize,
    out: Vec<Option<Vec<[f64; NUM_CLASSES]>>>,
}

impl<'t> Walker<'t> {
    fn new(tree: &'t PreflopTree, formations: &[Formation]) -> Walker<'t> {
        let mut parent = vec![(u32::MAX, 0); tree.nodes().len()];
        for (index, node) in tree.nodes().iter().enumerate() {
            for (slot, &child) in node.children().iter().enumerate() {
                parent[child as usize] = (index as u32, slot);
            }
        }
        Walker {
            tree,
            parent,
            wanted: formations
                .iter()
                .enumerate()
                .map(|(at, formation)| (formation.terminal, at))
                .collect(),
            stack: Vec::new(),
            next: PreflopTree::ROOT,
            decisions: 0,
            out: vec![None; formations.len()],
        }
    }

    /// Every seat's range at node `index`, from its parent's frame; the frames of finished
    /// subtrees are dropped.
    fn ranges_at(&mut self, index: u32) -> Vec<[f64; NUM_CLASSES]> {
        if index == PreflopTree::ROOT {
            return vec![[1.0; NUM_CLASSES]; self.tree.positions().len()];
        }
        let (parent, slot) = self.parent[index as usize];
        while self.stack.last().is_some_and(|frame| frame.index != parent) {
            self.stack.pop();
        }
        let frame = self
            .stack
            .last()
            .expect("a node's parent comes before it in pre-order");
        let mut ranges = frame.ranges.clone();
        ranges[frame.actor as usize] = frame.after[slot];
        ranges
    }

    /// Walks the terminals before the next decision, and the decision, with `node`'s strategy.
    fn decision(&mut self, node: &NodeStrategy) -> Result<(), FormationError> {
        loop {
            let index = self.next;
            if index as usize >= self.tree.nodes().len() {
                return Err(FormationError::Mismatch {
                    reason: format!(
                        "the file holds more than the tree's {} decisions",
                        self.decisions
                    ),
                });
            }
            self.next += 1;
            match self.tree.node(index) {
                PreflopNode::Terminal { .. } => self.terminal(index),
                PreflopNode::Player { actor, actions, .. } => {
                    self.check(index, *actor, actions, node)?;
                    let ranges = self.ranges_at(index);
                    let mine = ranges[*actor as usize];
                    let after = (0..actions.len())
                        .map(|k| {
                            let mut next = [0.0; NUM_CLASSES];
                            for class in 0..NUM_CLASSES {
                                next[class] = mine[class] * node.strategy[class][k];
                            }
                            next
                        })
                        .collect();
                    self.stack.push(Frame {
                        index,
                        actor: *actor,
                        ranges,
                        after,
                    });
                    self.decisions += 1;
                    return Ok(());
                }
            }
        }
    }

    fn terminal(&mut self, index: u32) {
        if let Some(&at) = self.wanted.get(&index) {
            let ranges = self.ranges_at(index);
            self.out[at] = Some(ranges);
        }
    }

    /// Refuses a decision that is not the tree's at `index`.
    fn check(
        &self,
        index: u32,
        actor: u8,
        actions: &[PreflopAction],
        node: &NodeStrategy,
    ) -> Result<(), FormationError> {
        let path = self.tree.path(index);
        let actor = self.tree.positions()[actor as usize].name();
        let tokens: Vec<String> = actions.iter().map(ToString::to_string).collect();
        let theirs: Vec<&str> = node.actions.iter().map(|a| a.token.as_str()).collect();
        if node.path != path || node.actor != actor || tokens != theirs {
            return Err(FormationError::Mismatch {
                reason: format!(
                    "decision {} is `{}`, {} to act with {}, where the tree has `{path}`, \
                     {actor} to act with {}",
                    self.decisions,
                    node.path,
                    node.actor,
                    theirs.join(" "),
                    tokens.join(" ")
                ),
            });
        }
        // The tokens name a raise by its size, so a tree of another stack or blinds can share
        // them: the chips each raise is to tell the two apart.
        if let Some((k, action)) = actions
            .iter()
            .enumerate()
            .find(|&(k, action)| node.actions[k].to != action.to())
        {
            return Err(FormationError::Mismatch {
                reason: format!(
                    "at `{path}`, `{}` is to {} in the file and to {} in the tree",
                    action,
                    chips(node.actions[k].to),
                    chips(action.to())
                ),
            });
        }
        if node.strategy.len() != NUM_CLASSES
            || node.strategy.iter().any(|row| row.len() != actions.len())
        {
            return Err(FormationError::Mismatch {
                reason: format!(
                    "the strategy at `{path}` is not {NUM_CLASSES} rows of {} actions",
                    actions.len()
                ),
            });
        }
        Ok(())
    }

    /// Walks the terminals after the last decision and gives each formation's ranges.
    fn finish(mut self, formations: &[Formation]) -> Result<Vec<Reach>, FormationError> {
        while (self.next as usize) < self.tree.nodes().len() {
            let index = self.next;
            self.next += 1;
            match self.tree.node(index) {
                PreflopNode::Terminal { .. } => self.terminal(index),
                PreflopNode::Player { .. } => {
                    return Err(FormationError::Mismatch {
                        reason: format!(
                            "the file holds {} decisions, and the tree has more",
                            self.decisions
                        ),
                    });
                }
            }
        }
        Ok(self
            .out
            .into_iter()
            .zip(formations)
            .map(|(ranges, formation)| {
                let ranges = ranges
                    .unwrap_or_else(|| panic!("`{}` is a terminal of the tree", formation.line));
                let reach = ranges
                    .iter()
                    .map(|range| {
                        let combos: f64 = range
                            .iter()
                            .enumerate()
                            .map(|(c, &w)| w * HandClass::from_index(c).num_combos() as f64)
                            .sum();
                        combos / 1326.0
                    })
                    .product();
                Reach { ranges, reach }
            })
            .collect())
    }
}

fn chips(to: Option<Chips>) -> String {
    to.map_or_else(|| "nothing".to_owned(), |to| to.to_string())
}

/// Refuses a strategy file whose recorded game is not `config`'s by its config hash
/// ([`checkpoint::config_hash`], DECISIONS P113). A file that records none passes.
fn check_game(config: &GameConfig, game: Option<&GameIdentity>) -> Result<(), FormationError> {
    let Some(game) = game else {
        return Ok(());
    };
    let expected = checkpoint::config_hash(config);
    if game.config_hash != expected {
        return Err(FormationError::OtherGame {
            name: config.name.clone(),
            file: game.config_hash,
            config: expected,
        });
    }
    Ok(())
}

fn check_config(config: &GameConfig, found: &str) -> Result<(), FormationError> {
    if found != config.name {
        return Err(FormationError::Mismatch {
            reason: format!("it is of config {found}, not {}", config.name),
        });
    }
    Ok(())
}

/// What `strategy` brings to each of `formations`, of the preflop tree `tree` of `config`, by
/// the formations' order.
pub fn reach_in(
    config: &GameConfig,
    tree: &PreflopTree,
    formations: &[Formation],
    strategy: &StrategyFile,
) -> Result<Vec<Reach>, FormationError> {
    check_config(config, &strategy.config)?;
    let mut walker = Walker::new(tree, formations);
    for node in &strategy.nodes {
        walker.decision(node)?;
    }
    let reach = walker.finish(formations)?;
    check_game(config, strategy.game.as_ref())?;
    Ok(reach)
}

/// As [`reach_in`], for the strategy file at `path`, read a decision at a time: the whole
/// strategy is never in memory. Gives the file's iterations and seed too.
pub fn reach_from(
    config: &GameConfig,
    tree: &PreflopTree,
    formations: &[Formation],
    path: &Path,
) -> Result<(Vec<Reach>, Source), FormationError> {
    let mut walker = Walker::new(tree, formations);
    let mut failed = None;
    let read = export::stream(path, &mut |_, node| {
        walker.decision(&node).map_err(|error| {
            let message = error.to_string();
            failed = Some(error);
            message
        })
    });
    if let Some(error) = failed {
        return Err(error);
    }
    let header = read?;
    check_config(config, header.config.as_deref().unwrap_or_default())?;
    let reach = walker.finish(formations)?;
    check_game(config, header.game.as_ref())?;
    let source = Source {
        file: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        iterations: header.iterations.unwrap_or_default(),
        seed: header.seed.unwrap_or_default(),
        game: header.game,
    };
    Ok((reach, source))
}

#[cfg(test)]
mod tests;
