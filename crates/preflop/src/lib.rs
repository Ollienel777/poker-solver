//! N-player MCCFR over the abstracted game, checkpoints and range export.
//!
//! Built in milestones M7 and M8. [`game`] is the abstracted game, the preflop tree with a small
//! postflop tree under each flop, one for all the flops of the same players, pot and stack, and
//! the layout of its information sets; [`abstraction`] is
//! what a player knows of its cards after the flop; [`solve`] is the Monte Carlo CFR that
//! solves it; [`checkpoint`] keeps its state in files a killed run resumes from; [`export`] is
//! the strategy as a file, and how far apart two strategies are; and [`formation`] is the lines
//! that reach a heads-up flop and the range files a strategy gives them.

pub mod abstraction;
pub mod checkpoint;
pub mod export;
pub mod formation;
pub mod game;
pub mod solve;

pub use abstraction::{AbstractionError, BucketFiles, CardAbstraction, HandCategories};
pub use checkpoint::{CheckpointError, Resumed};
pub use export::{
    Change, Distance, GameIdentity, StrategyError, StrategyFile, change_since, distance,
};
pub use formation::{
    Formation, FormationError, PotKind, Reach, Source, formations, reach_from, reach_in,
};
pub use game::{
    Decision, Game, GameError, GameMemory, GameSize, Line, MAX_SEATS, NO_STRATEGY, Node,
    PostflopTerminal, Round, Terminal, TerminalKind,
};
pub use solve::{MAX_ACTIONS, SolveError, SolveParams, Solver};
