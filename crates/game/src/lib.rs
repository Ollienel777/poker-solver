//! GameConfig, positions, action order, betting-tree builders and range files.
//!
//! The heads-up postflop tree is in [`tree`], the N-player preflop tree in [`preflop`], the
//! small postflop tree inside the preflop solve, for any number of players, in
//! [`abstract_tree`], and the betting rules they share in [`rules`]. Range files, which join the preflop and postflop
//! solvers, are in [`range_file`].

pub mod abstract_tree;
pub mod config;
mod order;
pub mod position;
pub mod preflop;
pub mod range_file;
pub mod rules;
pub mod tree;

pub use abstract_tree::{AbstractNode, AbstractOutcome, AbstractSpec, AbstractTree};
pub use config::{
    AbstractSizing, CHIPS_PER_BB, Chips, ConfigError, ForcedBet, ForcedBetKind, GameConfig, Limps,
    MAX_BET_FRACTION, MAX_RAISE_MULTIPLE, PostflopSizing, PreflopSizing, Rake, StreetSizing,
};
pub use position::{ParsePositionError, Position};
pub use preflop::{
    PreflopAction, PreflopCounts, PreflopEnd, PreflopNode, PreflopPathError, PreflopTree,
};
pub use range_file::{PlayerRange, RANGE_FILE_FORMAT, RangeFile, RangeFileError};
pub use tree::{
    Action, Node, NodeCounts, Outcome, PathError, PathErrorKind, Player, PostflopTree, Street,
    StreetCounts, TreeError, TreeSpec,
};
