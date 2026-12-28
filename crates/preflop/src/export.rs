//! The preflop strategy as data: its JSON file, and the distance between two strategies.
//!
//! # The file
//!
//! A strategy file, `strategy-NNNNNNNNNNNN.json.zst` beside the checkpoint of the same
//! iterations, holds a solve's average strategy at every preflop decision ([`StrategyFile`]), as
//! one JSON document compressed in one zstd frame with its checksum:
//!
//! ```json
//! {
//!   "format": 1,
//!   "config": "HU",
//!   "iterations": 20000000,
//!   "seed": 1,
//!   "game": {
//!     "config_hash": "5f0e3c2a9b71d846",
//!     "game_hash": "0c4d8e7f12a3b590",
//!     "abstraction": "9a1b2c3d4e5f6071",
//!     "buckets": [9, 9, 9]
//!   },
//!   "nodes": [
//!     {
//!       "path": "BTN r2.5",
//!       "actor": "BB",
//!       "actions": [{ "token": "f" }, { "token": "c" }, { "token": "r4", "to": 1000 }],
//!       "strategy": [[0.0, 0.01, 0.99], …]
//!     }
//!   ]
//! }
//! ```
//!
//! The nodes are the preflop decisions in the preflop tree's pre-order, the root first, each
//! named by its path with every action written out (DECISIONS P98). `to` is a raise's bet in
//! chips. `strategy` has a row per hand class, 169, in the 13x13 grid's order
//! ([`HandClass::index`]), and each row a probability per action, in the actions' order.
//!
//! `game` is the game the strategy was solved in ([`GameIdentity`], DECISIONS P110): the
//! checkpoint's config hash ([`checkpoint::config_hash`]), which covers the table, the stacks,
//! the forced bets, the rake and the preflop and abstract postflop sizes; the game's hash
//! ([`checkpoint::game_hash`]); and the card abstraction's fingerprint and bucket counts, which
//! with the config rebuild the game. Each hash is sixteen hex digits. Files written before it
//! have no `game`, and still load; a reader that predates it skips it, so the format is still 1.
//!
//! The file is written and read as a stream (DECISIONS P110). [`StrategyFile::write`] builds
//! each decision from the solver as it serializes it and passes the text through zstd 64 kB at a
//! time, under a temporary name that is synced and then renamed, as a checkpoint is; and
//! [`change_since`] reads a file a decision at a time against a solver's strategy. At 8 players
//! the whole strategy would be about 1.4 GB of small vectors, so neither ever holds it.
//! [`StrategyFile::load`] reads a whole file into memory, for the commands that show one, and
//! also reads the plain `strategy-NNNNNNNNNNNN.json` that solves wrote before the file was
//! compressed: the content is the same, and `float_roundtrip` reads every number back to the bit.
//!
//! [`prune`] keeps the files beside the checkpoints still in the folder and the first file of
//! each decade of iterations, so that comparisons across a long run stay possible ([`kept`]).
//!
//! # Distance
//!
//! [`distance`] measures how far apart two strategies of one game are, as the one number the
//! multiway solve's convergence is judged by (brief, multiway caveat; DECISIONS P110): the mean
//! over the preflop decisions, weighted by how often play reaches each, of the L1 distance
//! between the two strategies there, averaged over the hands that reach it.
//!
//! - Play starts at the root with every seat holding any hand. Along a line, a seat's *range*
//!   is each class's weight, its combos times the product of the seat's own probabilities of
//!   the actions it took; and the line's *reach* is the product, over its actions, of the
//!   probability that the acting seat's range takes the action. Both use the mean of the two
//!   strategies, so the distance is symmetric, and card removal between seats is left out.
//! - At a decision, the L1 distance of a class is `Σ_a |σ₁(a) − σ₂(a)|`, from 0 for the same
//!   strategy to 2 for strategies with no action in common, and the decision's distance is its
//!   classes', weighted by the actor's range.
//! - The distance is the decisions' distances weighted by their reach, over the sum of the
//!   reaches. A decision no range reaches counts nothing.
//!
//! It is taken a decision at a time in the files' pre-order, each decision's reach and ranges
//! from its parent's, and summed in that order, so the number is the same whether the
//! strategies are whole in memory ([`distance`]) or streamed ([`change_since`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use pk_core::{HandClass, NUM_CLASSES};
use pk_game::{PreflopAction, PreflopNode};

use crate::checkpoint::{self, CheckpointError};
use crate::game::Node;
use crate::solve::Solver;

/// The format version of a strategy file.
pub const STRATEGY_FORMAT: u32 = 1;

/// The zstd level of a strategy file: fast, since one is written while the solve waits.
const LEVEL: i32 = 3;

/// The bytes of JSON gathered before they go to zstd, so that serde's many small writes reach
/// the encoder a block at a time.
const BUFFER_BYTES: usize = 1 << 16;

/// The first four bytes of a zstd frame, by which a compressed file is told from plain JSON.
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// One action of a preflop decision: its token, and a raise's bet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionEntry {
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<u32>,
}

/// The average strategy at one preflop decision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeStrategy {
    /// The decision's path, every action written out.
    pub path: String,
    /// The position to act.
    pub actor: String,
    pub actions: Vec<ActionEntry>,
    /// A row per hand class, a probability per action.
    pub strategy: Vec<Vec<f64>>,
}

/// The game a strategy was solved in, as a strategy file records it (DECISIONS P110): the hashes
/// a checkpoint's header holds, and what rebuilding the game needs beside the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameIdentity {
    /// The config's hash, [`checkpoint::config_hash`]: what a reader with only the config checks.
    #[serde(with = "hex")]
    pub config_hash: u64,
    /// The game's hash, [`checkpoint::game_hash`].
    #[serde(with = "hex")]
    pub game_hash: u64,
    /// The card abstraction's fingerprint.
    #[serde(with = "hex")]
    pub abstraction: u64,
    /// The buckets on the flop, the turn and the river.
    pub buckets: [usize; 3],
}

impl GameIdentity {
    /// The identity of the solver's game.
    pub fn of(solver: &Solver) -> GameIdentity {
        let game = solver.game();
        GameIdentity {
            config_hash: checkpoint::config_hash(game.config()),
            game_hash: checkpoint::game_hash(game),
            abstraction: solver.abstraction().fingerprint(),
            buckets: game.buckets(),
        }
    }
}

impl fmt::Display for GameIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [flop, turn, river] = self.buckets;
        write!(
            f,
            "config hash {:016x}, game hash {:016x}, abstraction {:016x}, {flop}/{turn}/{river} \
             buckets",
            self.config_hash, self.game_hash, self.abstraction
        )
    }
}

/// A `u64` as sixteen hex digits, so that a hash reads as the errors print it and survives a
/// JSON reader whose numbers are doubles.
mod hex {
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{value:016x}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.len() != 16 {
            return Err(de::Error::custom(format!(
                "`{text}` is not sixteen hex digits"
            )));
        }
        u64::from_str_radix(&text, 16)
            .map_err(|_| de::Error::custom(format!("`{text}` is not sixteen hex digits")))
    }
}

/// A solve's average strategy at every preflop decision, as the
/// [module documentation](self#the-file) lays it out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrategyFile {
    pub format: u32,
    pub config: String,
    pub iterations: u64,
    pub seed: u64,
    /// The game it was solved in; `None` in a file written before files recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<GameIdentity>,
    pub nodes: Vec<NodeStrategy>,
}

#[derive(Debug, Error)]
pub enum StrategyError {
    #[error("could not {action} {}: {source}", .path.display())]
    Io {
        action: &'static str,
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("{} is not a strategy file: {source}", .path.display())]
    Json {
        path: std::path::PathBuf,
        source: serde_json::Error,
    },
    #[error("{} is of strategy format {found}, and this solver reads {STRATEGY_FORMAT}", .path.display())]
    Format {
        path: std::path::PathBuf,
        found: u32,
    },
    #[error(
        "the two strategies are of different games: {reason}; compare two solves of one config"
    )]
    Different { reason: String },
    #[error(transparent)]
    Checkpoint(#[from] CheckpointError),
}

fn io(action: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> StrategyError {
    let path = path.to_path_buf();
    move |source| StrategyError::Io {
        action,
        path,
        source,
    }
}

/// The solver's average strategy at its `index`th preflop decision, in pre-order.
fn node_strategy(solver: &Solver, index: usize) -> NodeStrategy {
    let game = solver.game();
    let tree = game.preflop_tree();
    let (tree_index, game_index) = game.preflop_decisions()[index];
    let PreflopNode::Player { actor, actions, .. } = tree.node(tree_index) else {
        unreachable!("a preflop decision is a player node");
    };
    let Node::Decision(decision) = game.node(game_index) else {
        unreachable!("a preflop decision is a decision");
    };
    let mut row = vec![0.0; actions.len()];
    let strategy = (0..NUM_CLASSES)
        .map(|class| {
            solver.average_strategy(&decision, class, &mut row);
            row.clone()
        })
        .collect();
    NodeStrategy {
        path: tree.path(tree_index),
        actor: tree.positions()[*actor as usize].to_string(),
        actions: actions
            .iter()
            .map(|&action| ActionEntry {
                token: action.to_string(),
                to: match action {
                    PreflopAction::Raise { to, .. } | PreflopAction::AllIn { to } => Some(to),
                    _ => None,
                },
            })
            .collect(),
        strategy,
    }
}

/// The solver's preflop decisions as a JSON array, each built as it is written and dropped
/// after, so that a file written from the solver never holds the whole strategy.
struct SolverNodes<'a, 'g>(&'a Solver<'g>);

impl Serialize for SolverNodes<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let decisions = self.0.game().preflop_decisions().len();
        serializer.collect_seq((0..decisions).map(|index| node_strategy(self.0, index)))
    }
}

/// A strategy file whose nodes come from anywhere: its fields are [`StrategyFile`]'s, in its
/// order, so that both serialize to the same bytes.
#[derive(Serialize)]
struct FileOf<'a, N: Serialize> {
    format: u32,
    config: &'a str,
    iterations: u64,
    seed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    game: Option<GameIdentity>,
    nodes: N,
}

/// Writes `value` as JSON through zstd to `path`, under a temporary name first, synced, then
/// renamed, so that a file with a strategy file's name is always whole.
fn write_json(path: &Path, value: &impl Serialize) -> Result<(), StrategyError> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = dir.join(format!(".{name}.tmp"));
    {
        let write = || io("write", &temporary);
        let file = File::create(&temporary).map_err(write())?;
        let mut encoder =
            zstd::Encoder::new(file, LEVEL).map_err(io("compress for", &temporary))?;
        encoder
            .include_checksum(true)
            .map_err(io("compress for", &temporary))?;
        let mut out = BufWriter::with_capacity(BUFFER_BYTES, encoder);
        serde_json::to_writer(&mut out, value)
            .map_err(std::io::Error::from)
            .map_err(write())?;
        let encoder = out
            .into_inner()
            .map_err(|error| error.into_error())
            .map_err(write())?;
        let file = encoder.finish().map_err(write())?;
        file.sync_all().map_err(io("sync", &temporary))?;
    }
    fs::rename(&temporary, path).map_err(io("rename", &temporary))?;
    // On Unix a rename is only durable once the folder is synced; Windows cannot open a folder
    // as a file, and its rename is written through.
    #[cfg(unix)]
    {
        if let Ok(folder) = File::open(dir) {
            let _ = folder.sync_all();
        }
    }
    Ok(())
}

/// Opens a strategy file for reading, through zstd if it starts with zstd's magic number and as
/// plain JSON otherwise, the form strategy files had before DECISIONS P110 was revised.
fn open(path: &Path) -> Result<Box<dyn BufRead>, StrategyError> {
    let mut file = File::open(path).map_err(io("read", path))?;
    let mut magic = Vec::with_capacity(ZSTD_MAGIC.len());
    (&mut file)
        .take(ZSTD_MAGIC.len() as u64)
        .read_to_end(&mut magic)
        .map_err(io("read", path))?;
    file.seek(SeekFrom::Start(0)).map_err(io("read", path))?;
    if magic == ZSTD_MAGIC {
        let decoder = zstd::Decoder::new(file).map_err(io("decompress", path))?;
        Ok(Box::new(BufReader::with_capacity(BUFFER_BYTES, decoder)))
    } else {
        Ok(Box::new(BufReader::with_capacity(BUFFER_BYTES, file)))
    }
}

impl StrategyFile {
    /// The solver's average strategy at every preflop decision.
    pub fn of(solver: &Solver) -> StrategyFile {
        let game = solver.game();
        StrategyFile {
            format: STRATEGY_FORMAT,
            config: game.config().name.clone(),
            iterations: solver.iterations(),
            seed: solver.params().seed,
            game: Some(GameIdentity::of(solver)),
            nodes: (0..game.preflop_decisions().len())
                .map(|index| node_strategy(solver, index))
                .collect(),
        }
    }

    /// The file name of the strategy at `iterations`, compressed.
    pub fn file_name(iterations: u64) -> String {
        format!("strategy-{iterations:012}.json.zst")
    }

    /// The name the strategy at `iterations` had as plain JSON, before DECISIONS P110 was
    /// revised; such files still load.
    pub fn plain_file_name(iterations: u64) -> String {
        format!("strategy-{iterations:012}.json")
    }

    /// The strategy file at `iterations` in `dir`: the compressed one, else a plain JSON one.
    pub fn find_in(dir: &Path, iterations: u64) -> Option<PathBuf> {
        [
            Self::file_name(iterations),
            Self::plain_file_name(iterations),
        ]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
    }

    /// The strategy file of the most iterations in `dir`, compressed or plain JSON, the
    /// compressed one if both are there. `None` if it holds none.
    pub fn newest_in(dir: &Path) -> Result<Option<PathBuf>, StrategyError> {
        let mut newest: Option<u64> = None;
        for entry in fs::read_dir(dir).map_err(io("read", dir))? {
            let entry = entry.map_err(io("read", dir))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(digits) = name.strip_prefix("strategy-").and_then(|rest| {
                rest.strip_suffix(".json.zst")
                    .or_else(|| rest.strip_suffix(".json"))
            }) else {
                continue;
            };
            if digits.len() == 12
                && let Ok(iterations) = digits.parse::<u64>()
            {
                newest = Some(newest.map_or(iterations, |at| at.max(iterations)));
            }
        }
        Ok(newest.and_then(|iterations| Self::find_in(dir, iterations)))
    }

    /// Writes the solver's average strategy to its file in `dir`, made if missing, as
    /// [`StrategyFile::of`] would hold it, but a decision at a time: the whole strategy is never
    /// in memory. Returns the file's path.
    pub fn write(solver: &Solver, dir: &Path) -> Result<PathBuf, StrategyError> {
        fs::create_dir_all(dir).map_err(io("make the folder", dir))?;
        let path = dir.join(Self::file_name(solver.iterations()));
        let game = solver.game();
        write_json(
            &path,
            &FileOf {
                format: STRATEGY_FORMAT,
                config: &game.config().name,
                iterations: solver.iterations(),
                seed: solver.params().seed,
                game: Some(GameIdentity::of(solver)),
                nodes: SolverNodes(solver),
            },
        )?;
        Ok(path)
    }

    /// Writes the file as JSON through zstd, streamed.
    pub fn save(&self, path: &Path) -> Result<(), StrategyError> {
        write_json(path, self)
    }

    /// Reads a file that [`StrategyFile::save`] or [`StrategyFile::write`] wrote, or a plain JSON
    /// one, streamed: the text is never whole in memory.
    pub fn load(path: &Path) -> Result<StrategyFile, StrategyError> {
        let reader = open(path)?;
        let file: StrategyFile =
            serde_json::from_reader(reader).map_err(|source| StrategyError::Json {
                path: path.to_path_buf(),
                source,
            })?;
        if file.format != STRATEGY_FORMAT {
            return Err(StrategyError::Format {
                path: path.to_path_buf(),
                found: file.format,
            });
        }
        Ok(file)
    }

    /// The node of a path, written out in full.
    pub fn node(&self, path: &str) -> Option<&NodeStrategy> {
        self.nodes.iter().find(|node| node.path == path)
    }

    /// The decision a path leads to, read as `PreflopTree::find` reads one: items of a position
    /// and a token separated by commas, in which a player whose turn comes before the next
    /// position named folds (DECISIONS P98). Fails with what went wrong at the first item that
    /// does not lead to a decision the file holds.
    pub fn find(&self, path: &str) -> Result<&NodeStrategy, String> {
        let mut at = self
            .node("")
            .ok_or_else(|| "the file holds no root".to_string())?;
        for item in path
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
        {
            let words: Vec<&str> = item.split_whitespace().collect();
            let [position, token] = words[..] else {
                return Err(format!(
                    "`{item}` is not a position and an action, such as `BTN r2.5`"
                ));
            };
            loop {
                let next = |token: &str| {
                    let step = format!("{} {token}", at.actor);
                    if at.path.is_empty() {
                        step
                    } else {
                        format!("{}, {step}", at.path)
                    }
                };
                if at.actor.eq_ignore_ascii_case(position) {
                    if !at.actions.iter().any(|a| a.token == token) {
                        let tokens: Vec<String> = at
                            .actions
                            .iter()
                            .map(|a| format!("`{}`", a.token))
                            .collect();
                        return Err(format!(
                            "`{item}` is not an action at `{}`; the actions there are {}",
                            at.path,
                            tokens.join(", ")
                        ));
                    }
                    at = self.node(&next(token)).ok_or_else(|| {
                        format!("`{item}` ends the preflop betting, so it leads to no decision")
                    })?;
                    break;
                }
                if !at.actions.iter().any(|a| a.token == "f") {
                    return Err(format!(
                        "`{item}` cannot be reached: {} is to act at `{}` and cannot fold",
                        at.actor, at.path
                    ));
                }
                at = self.node(&next("f")).ok_or_else(|| {
                    format!("`{item}` comes after the end of the preflop betting")
                })?;
            }
        }
        Ok(at)
    }

    /// The range of the seat to act at a node: each class's combos times the product of that
    /// seat's own probabilities of the actions it took on the way, in the order of the classes.
    pub fn range_at(&self, node: &NodeStrategy) -> Vec<f64> {
        let mut range: Vec<f64> = (0..NUM_CLASSES)
            .map(|class| HandClass::from_index(class).num_combos() as f64)
            .collect();
        let mut path = String::new();
        for item in node.path.split(", ").filter(|item| !item.is_empty()) {
            let Some(at) = self.node(&path) else {
                break;
            };
            if at.actor == node.actor {
                let token = item.split_whitespace().nth(1).unwrap_or("");
                if let Some(k) = at.actions.iter().position(|a| a.token == token) {
                    for (class, weight) in range.iter_mut().enumerate() {
                        *weight *= at.strategy[class][k];
                    }
                }
            }
            path = if path.is_empty() {
                item.to_string()
            } else {
                format!("{path}, {item}")
            };
        }
        range
    }
}

/// How far apart two strategies are, as the [module documentation](self#distance) defines it.
#[derive(Debug, Clone, PartialEq)]
pub struct Distance {
    /// The mean distance, weighted by reach.
    pub mean: f64,
    /// Each decision's path, reach and distance, in pre-order.
    pub nodes: Vec<(String, f64, f64)>,
}

/// A decision the accumulator has seen whose subtree may still be to come: what its children
/// need of it.
struct Frame {
    path: String,
    actor: String,
    tokens: Vec<String>,
    /// The range of each seat that has acted on the way to it.
    ranges: HashMap<String, Vec<f64>>,
    /// For each action, the reach of the child it leads to and the actor's range there.
    children: Vec<(f64, Vec<f64>)>,
}

/// The distance of [`distance`], taken a decision at a time in the files' pre-order, so that
/// neither strategy need be whole in memory.
///
/// The frames on its stack are the decisions on the line to the last one seen. A decision's
/// parent is the frame whose path is its own less the last item; in pre-order it is on the
/// stack, and the frames above it, whose subtrees are done, are dropped. Each decision's reach
/// and distance are computed as a walk of the whole tree from the root computes them, and summed
/// in pre-order, so the mean is the same to the bit as the one [`distance`] gave before it
/// streamed.
struct Accumulator {
    combos: Vec<f64>,
    stack: Vec<Frame>,
    seen: usize,
    total: f64,
    weighted: f64,
    nodes: Option<Vec<(String, f64, f64)>>,
}

impl Accumulator {
    fn new(keep_nodes: bool) -> Accumulator {
        Accumulator {
            combos: (0..NUM_CLASSES)
                .map(|class| HandClass::from_index(class).num_combos() as f64)
                .collect(),
            stack: Vec::new(),
            seen: 0,
            // The sums start as `Iterator::sum` starts them.
            total: std::iter::empty::<f64>().sum(),
            weighted: std::iter::empty::<f64>().sum(),
            nodes: keep_nodes.then(Vec::new),
        }
    }

    /// Adds the next decision in pre-order, `x` of one strategy and `y` of the other, of one
    /// path and one list of actions. A decision whose parent is not on the line to the last one
    /// seen is out of pre-order, as no file the solver writes is, and is refused rather than
    /// counted as unreached.
    fn add(&mut self, x: &NodeStrategy, y: &NodeStrategy) -> Result<(), StrategyError> {
        let first = self.seen == 0;
        self.seen += 1;
        // The reach and the seats' ranges at this decision, from its parent's frame.
        let found = if first {
            Some((1.0, HashMap::new()))
        } else {
            let (prefix, item) = x.path.rsplit_once(", ").unwrap_or(("", x.path.as_str()));
            let parent = self.stack.iter().rposition(|frame| {
                frame.path == prefix
                    && item
                        .strip_prefix(frame.actor.as_str())
                        .and_then(|rest| rest.strip_prefix(' '))
                        .is_some_and(|token| frame.tokens.iter().any(|t| t == token))
            });
            parent.map(|at| {
                self.stack.truncate(at + 1);
                let frame = &self.stack[at];
                let token = &item[frame.actor.len() + 1..];
                let k = frame.tokens.iter().position(|t| t == token).unwrap();
                let (reach, next) = &frame.children[k];
                let mut ranges = frame.ranges.clone();
                ranges.insert(frame.actor.clone(), next.clone());
                (*reach, ranges)
            })
        };
        let Some((reach, ranges)) = found else {
            return Err(StrategyError::Different {
                reason: format!(
                    "`{}` does not follow its parent in pre-order, as the decisions of a \
                     strategy file do",
                    x.path
                ),
            });
        };
        let range = ranges
            .get(&x.actor)
            .cloned()
            .unwrap_or_else(|| self.combos.clone());
        let mass: f64 = range.iter().sum();
        let mut node_distance = 0.0;
        if mass > 0.0 {
            for class in 0..NUM_CLASSES {
                let l1: f64 = x.strategy[class]
                    .iter()
                    .zip(&y.strategy[class])
                    .map(|(p, q)| (p - q).abs())
                    .sum();
                node_distance += range[class] * l1;
            }
            node_distance /= mass;
        }
        self.total += reach;
        self.weighted += reach * node_distance;
        if let Some(nodes) = &mut self.nodes {
            nodes.push((x.path.clone(), reach, node_distance));
        }
        let children = (0..x.actions.len())
            .map(|k| {
                let mean = |class: usize| (x.strategy[class][k] + y.strategy[class][k]) / 2.0;
                let next: Vec<f64> = (0..NUM_CLASSES).map(|c| range[c] * mean(c)).collect();
                let taken: f64 = next.iter().sum();
                let child_reach = if mass > 0.0 {
                    reach * taken / mass
                } else {
                    0.0
                };
                (child_reach, next)
            })
            .collect();
        self.stack.push(Frame {
            path: x.path.clone(),
            actor: x.actor.clone(),
            tokens: x.actions.iter().map(|a| a.token.clone()).collect(),
            ranges,
            children,
        });
        Ok(())
    }

    fn mean(&self) -> f64 {
        if self.total > 0.0 {
            self.weighted / self.total
        } else {
            0.0
        }
    }
}

/// Why two decisions at the same place in two strategies are not of one game, if they are not.
fn mismatch(x: &NodeStrategy, y: &NodeStrategy) -> Option<StrategyError> {
    (x.path != y.path || x.actions != y.actions).then(|| StrategyError::Different {
        reason: format!("one has `{}` where the other has `{}`", x.path, y.path),
    })
}

/// The distance between two strategies of one game. Two files that both record their game
/// ([`GameIdentity`]) are refused if their config hashes differ; a game hash, abstraction or
/// bucket counts that differ under one config hash are not refused, for the caller to show.
pub fn distance(a: &StrategyFile, b: &StrategyFile) -> Result<Distance, StrategyError> {
    if a.config != b.config || a.nodes.len() != b.nodes.len() {
        return Err(StrategyError::Different {
            reason: format!(
                "config {} with {} decisions, and config {} with {}",
                a.config,
                a.nodes.len(),
                b.config,
                b.nodes.len()
            ),
        });
    }
    if let (Some(x), Some(y)) = (&a.game, &b.game)
        && x.config_hash != y.config_hash
    {
        return Err(StrategyError::Different {
            reason: format!(
                "both are of config {}, but one's config hash is {:016x} and the other's \
                 {:016x}, so the stacks, forced bets, rake, or preflop or abstract postflop \
                 sizes differ",
                a.config, x.config_hash, y.config_hash
            ),
        });
    }
    if let Some(error) = a
        .nodes
        .iter()
        .zip(&b.nodes)
        .find_map(|(x, y)| mismatch(x, y))
    {
        return Err(error);
    }
    let mut accumulator = Accumulator::new(true);
    for (x, y) in a.nodes.iter().zip(&b.nodes) {
        accumulator.add(x, y)?;
    }
    Ok(Distance {
        mean: accumulator.mean(),
        nodes: accumulator.nodes.take().unwrap_or_default(),
    })
}

/// How far a solver's strategy has moved since a strategy file of its solve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    /// The iterations of the file.
    pub iterations: u64,
    /// The [`distance`] from the file's strategy to the solver's.
    pub mean: f64,
}

/// The fields of a strategy file other than its nodes, as a streamed read finds them.
#[derive(Debug, Default)]
pub(crate) struct Header {
    pub(crate) format: Option<u32>,
    pub(crate) config: Option<String>,
    pub(crate) iterations: Option<u64>,
    pub(crate) seed: Option<u64>,
    pub(crate) game: Option<GameIdentity>,
}

/// What a streamed read hands each decision to, with its index; an error stops the read.
pub(crate) type OnNode<'f> = &'f mut dyn FnMut(usize, NodeStrategy) -> Result<(), String>;

struct FileVisitor<'f> {
    on_node: OnNode<'f>,
}

impl<'de> Visitor<'de> for FileVisitor<'_> {
    type Value = Header;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a strategy file")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Header, A::Error> {
        let mut header = Header::default();
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "format" => {
                    let format: u32 = map.next_value()?;
                    header.format = Some(format);
                    if format != STRATEGY_FORMAT {
                        // Another format's nodes may not read as these: skip the rest.
                        while map.next_key::<IgnoredAny>()?.is_some() {
                            map.next_value::<IgnoredAny>()?;
                        }
                        return Ok(header);
                    }
                }
                "config" => header.config = Some(map.next_value()?),
                "iterations" => header.iterations = Some(map.next_value()?),
                "seed" => header.seed = Some(map.next_value()?),
                "game" => header.game = Some(map.next_value()?),
                "nodes" => map.next_value_seed(NodesSeed {
                    on_node: &mut *self.on_node,
                })?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        for (field, missing) in [
            ("format", header.format.is_none()),
            ("config", header.config.is_none()),
            ("iterations", header.iterations.is_none()),
            ("seed", header.seed.is_none()),
        ] {
            if missing {
                return Err(de::Error::missing_field(field));
            }
        }
        Ok(header)
    }
}

struct NodesSeed<'f> {
    on_node: OnNode<'f>,
}

impl<'de> DeserializeSeed<'de> for NodesSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for NodesSeed<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a list of decisions")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let mut index = 0;
        while let Some(node) = seq.next_element::<NodeStrategy>()? {
            (self.on_node)(index, node).map_err(de::Error::custom)?;
            index += 1;
        }
        Ok(())
    }
}

/// Reads a strategy file a decision at a time, handing each to `on_node`; returns the other
/// fields. A file of another format is read no further than its format.
pub(crate) fn stream(path: &Path, on_node: OnNode) -> Result<Header, StrategyError> {
    let json = |source| StrategyError::Json {
        path: path.to_path_buf(),
        source,
    };
    let mut deserializer = serde_json::Deserializer::from_reader(open(path)?);
    let header = deserializer
        .deserialize_map(FileVisitor { on_node })
        .map_err(json)?;
    deserializer.end().map_err(json)?;
    match header.format {
        Some(STRATEGY_FORMAT) => Ok(header),
        found => Err(StrategyError::Format {
            path: path.to_path_buf(),
            found: found.unwrap_or_default(),
        }),
    }
}

/// The [`distance`] from the strategy in the file at `path` to the solver's, taken as the file
/// is read and as the solver's strategy at each decision is computed, so that neither is ever
/// whole in memory: the change since the last checkpoint that `solve-preflop` prints.
pub fn change_since(path: &Path, solver: &Solver) -> Result<Change, StrategyError> {
    let decisions = solver.game().preflop_decisions().len();
    let mut accumulator = Accumulator::new(false);
    let mut different = None;
    let mut seen = 0;
    let read = stream(path, &mut |index, node| {
        seen = index + 1;
        if index >= decisions {
            different = Some(StrategyError::Different {
                reason: format!(
                    "{} holds more decisions than the solve's {decisions}",
                    path.display()
                ),
            });
            return Err("too many decisions".to_string());
        }
        let ours = node_strategy(solver, index);
        if let Some(error) = mismatch(&node, &ours) {
            different = Some(error);
            return Err("a different game".to_string());
        }
        if let Err(error) = accumulator.add(&node, &ours) {
            different = Some(error);
            return Err("a decision out of pre-order".to_string());
        }
        Ok(())
    });
    if let Some(error) = different {
        return Err(error);
    }
    let header = read?;
    let config = header.config.unwrap_or_default();
    let ours = &solver.game().config().name;
    if &config != ours || seen != decisions {
        return Err(StrategyError::Different {
            reason: format!(
                "config {config} with {seen} decisions, and config {ours} with {decisions}"
            ),
        });
    }
    Ok(Change {
        iterations: header.iterations.unwrap_or_default(),
        mean: accumulator.mean(),
    })
}

/// The iterations of the strategy files to keep, of those at `strategies`, beside checkpoints
/// at `checkpoints` (DECISIONS P110): those beside a checkpoint, and in each decade of
/// iterations, `[10^k, 10^(k+1))`, the first.
pub fn kept(strategies: &[u64], checkpoints: &[u64]) -> BTreeSet<u64> {
    let decade = |iterations: u64| iterations.checked_ilog10().map_or(0, |k| k + 1);
    let mut first: BTreeMap<u32, u64> = BTreeMap::new();
    for &iterations in strategies {
        first
            .entry(decade(iterations))
            .and_modify(|at| *at = (*at).min(iterations))
            .or_insert(iterations);
    }
    let mut keep: BTreeSet<u64> = first.into_values().collect();
    keep.extend(strategies.iter().filter(|s| checkpoints.contains(s)));
    keep
}

/// Removes from `dir` the compressed strategy files that [`kept`] does not keep, given the
/// checkpoints in it, and temporary files a killed write left. Plain JSON files, written before
/// the rule, are left alone. Returns the files removed.
pub fn prune(dir: &Path) -> Result<Vec<PathBuf>, StrategyError> {
    let checkpoints: Vec<u64> = checkpoint::list(dir)?
        .into_iter()
        .map(|(iterations, _)| iterations)
        .collect();
    let mut strategies = Vec::new();
    let mut removed = Vec::new();
    for entry in fs::read_dir(dir).map_err(io("read", dir))? {
        let entry = entry.map_err(io("read", dir))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".strategy-") && name.ends_with(".json.zst.tmp") {
            if fs::remove_file(entry.path()).is_ok() {
                removed.push(entry.path());
            }
            continue;
        }
        let Some(digits) = name
            .strip_prefix("strategy-")
            .and_then(|rest| rest.strip_suffix(".json.zst"))
        else {
            continue;
        };
        if let Ok(iterations) = digits.parse::<u64>() {
            strategies.push((iterations, entry.path()));
        }
    }
    let iterations: Vec<u64> = strategies.iter().map(|&(i, _)| i).collect();
    let keep = kept(&iterations, &checkpoints);
    strategies.sort();
    for (iterations, path) in strategies {
        if !keep.contains(&iterations) {
            fs::remove_file(&path).map_err(io("remove", &path))?;
            removed.push(path);
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests;
