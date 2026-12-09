//! The preflop strategy as data: its JSON file, and the distance between two strategies.
//!
//! # The file
//!
//! A strategy file, `strategy-NNNNNNNNNNNN.json` beside the checkpoint of the same iterations,
//! holds a solve's average strategy at every preflop decision ([`StrategyFile`]):
//!
//! ```json
//! {
//!   "format": 1,
//!   "config": "HU",
//!   "iterations": 20000000,
//!   "seed": 1,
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

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use pk_core::{HandClass, NUM_CLASSES};
use pk_game::{PreflopAction, PreflopNode};

use crate::game::Node;
use crate::solve::Solver;

/// The format version of a strategy file.
pub const STRATEGY_FORMAT: u32 = 1;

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

/// A solve's average strategy at every preflop decision, as the
/// [module documentation](self#the-file) lays it out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrategyFile {
    pub format: u32,
    pub config: String,
    pub iterations: u64,
    pub seed: u64,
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
}

impl StrategyFile {
    /// The solver's average strategy at every preflop decision.
    pub fn of(solver: &Solver) -> StrategyFile {
        let game = solver.game();
        let tree = game.preflop_tree();
        let nodes =
            game.preflop_decisions()
                .iter()
                .map(|&(tree_index, game_index)| {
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
                                    PreflopAction::Raise { to, .. }
                                    | PreflopAction::AllIn { to } => Some(to),
                                    _ => None,
                                },
                            })
                            .collect(),
                        strategy,
                    }
                })
                .collect();
        StrategyFile {
            format: STRATEGY_FORMAT,
            config: game.config().name.clone(),
            iterations: solver.iterations(),
            seed: solver.params().seed,
            nodes,
        }
    }

    /// The file name of the strategy at `iterations`.
    pub fn file_name(iterations: u64) -> String {
        format!("strategy-{iterations:012}.json")
    }

    /// Writes the file as JSON.
    pub fn save(&self, path: &Path) -> Result<(), StrategyError> {
        let text = serde_json::to_string(self).expect("a strategy serializes");
        std::fs::write(path, text).map_err(|source| StrategyError::Io {
            action: "write",
            path: path.to_path_buf(),
            source,
        })
    }

    /// Reads a file that [`StrategyFile::save`] wrote.
    pub fn load(path: &Path) -> Result<StrategyFile, StrategyError> {
        let text = std::fs::read_to_string(path).map_err(|source| StrategyError::Io {
            action: "read",
            path: path.to_path_buf(),
            source,
        })?;
        let file: StrategyFile =
            serde_json::from_str(&text).map_err(|source| StrategyError::Json {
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

/// The distance between two strategies of one game.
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
    for (x, y) in a.nodes.iter().zip(&b.nodes) {
        if x.path != y.path || x.actions != y.actions {
            return Err(StrategyError::Different {
                reason: format!("one has `{}` where the other has `{}`", x.path, y.path),
            });
        }
    }
    let index: HashMap<&str, usize> = a
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.path.as_str(), i))
        .collect();
    let combos: Vec<f64> = (0..NUM_CLASSES)
        .map(|class| HandClass::from_index(class).num_combos() as f64)
        .collect();
    let mut nodes = vec![(String::new(), 0.0, 0.0); a.nodes.len()];
    // Each entry: a decision, its reach, and the range of each seat that has acted so far; a
    // seat that has not holds every hand.
    let mut stack: Vec<(usize, f64, HashMap<String, Vec<f64>>)> = Vec::new();
    if !a.nodes.is_empty() {
        stack.push((0, 1.0, HashMap::new()));
    }
    while let Some((at, reach, ranges)) = stack.pop() {
        let (x, y) = (&a.nodes[at], &b.nodes[at]);
        let range = ranges
            .get(&x.actor)
            .cloned()
            .unwrap_or_else(|| combos.clone());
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
        nodes[at] = (x.path.clone(), reach, node_distance);
        for (k, action) in x.actions.iter().enumerate() {
            let item = format!("{} {}", x.actor, action.token);
            let child = if x.path.is_empty() {
                item
            } else {
                format!("{}, {item}", x.path)
            };
            let Some(&child) = index.get(child.as_str()) else {
                continue;
            };
            let mean = |class: usize| (x.strategy[class][k] + y.strategy[class][k]) / 2.0;
            let next: Vec<f64> = (0..NUM_CLASSES).map(|c| range[c] * mean(c)).collect();
            let taken: f64 = next.iter().sum();
            let child_reach = if mass > 0.0 {
                reach * taken / mass
            } else {
                0.0
            };
            let mut ranges = ranges.clone();
            ranges.insert(x.actor.clone(), next);
            stack.push((child, child_reach, ranges));
        }
    }
    let total: f64 = nodes.iter().map(|n| n.1).sum();
    let mean = if total > 0.0 {
        nodes.iter().map(|n| n.1 * n.2).sum::<f64>() / total
    } else {
        0.0
    };
    Ok(Distance { mean, nodes })
}

#[cfg(test)]
mod tests;
