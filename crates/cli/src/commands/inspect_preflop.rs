//! `solver inspect-preflop`: shows a preflop strategy file at one decision.
//!
//! It prints who acts, how much of each class reaches the decision in the actor's own range,
//! each action's frequency over that range, and a 13x13 grid of each action's frequency per
//! class, in plain text as `inspect` prints a postflop node (DECISIONS P74). With `--against`, it
//! also compares one action with a range file's range, as the M7 gate reads a recorded chart:
//! both frequencies over the actor's range, and a grid of the difference per class.
//!
//! It takes no config, so the game the file records (DECISIONS P110) is shown, not checked.

use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use clap::{Args as ClapArgs, ValueEnum};
use pk_core::{HandClass, NUM_CLASSES};
use pk_game::RangeFile;
use pk_preflop::{GameIdentity, StrategyFile};

use crate::format::{self, field, list, share, thousands};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Side {
    Oop,
    Ip,
}

/// The options of `solver inspect-preflop`.
#[derive(Debug, ClapArgs)]
pub struct Args {
    /// A strategy file that solve-preflop wrote, `strategy-<iterations>.json.zst`, or a plain
    /// `.json` one
    #[arg(value_name = "FILE")]
    pub file: PathBuf,

    /// The decision: its line, such as `BTN r2.5`, in which folds may be left out [default: the
    /// root]
    #[arg(long, value_name = "PATH", default_value = "")]
    pub node: String,

    /// A range file to compare one action with
    #[arg(long, value_name = "RANGE_FILE", requires_all = ["side", "action"])]
    pub against: Option<PathBuf>,

    /// The side of the range file to compare: the player first or last to act after the flop
    #[arg(long, value_enum, requires = "against")]
    pub side: Option<Side>,

    /// The action whose frequency the range file's range stands for, such as `r2.5` or `c`
    #[arg(long, value_name = "TOKEN", requires = "against")]
    pub action: Option<String>,
}

pub fn run(args: &Args) -> Result<()> {
    let file = StrategyFile::load(&args.file)?;
    let node = file
        .find(&args.node)
        .map_err(|error| anyhow!("{error}; give a line such as `BTN r2.5`"))?;
    let range = file.range_at(node);
    let mass: f64 = range.iter().sum();

    field(
        "Strategy",
        format!(
            "{}, {} iterations, seed {}, from {}",
            file.config,
            thousands(file.iterations),
            file.seed,
            args.file.display()
        ),
    );
    field("Game", game(file.game.as_ref()));
    let place = if node.path.is_empty() {
        "the root".to_string()
    } else {
        format!("`{}`", node.path)
    };
    field("Node", format!("{place}: {} to act", node.actor));
    field(
        "Range",
        format!(
            "{mass:.1} of the 1,326 combos reach it in {}'s own range, {}",
            node.actor,
            share(mass / 1326.0)
        ),
    );
    let frequency = |k: usize| -> f64 {
        if mass > 0.0 {
            (0..NUM_CLASSES)
                .map(|c| range[c] * node.strategy[c][k])
                .sum::<f64>()
                / mass
        } else {
            0.0
        }
    };
    let actions: Vec<String> = node
        .actions
        .iter()
        .enumerate()
        .map(|(k, action)| format!("{} {}", action.token, share(frequency(k))))
        .collect();
    field("Actions", list(&actions));
    for (k, action) in node.actions.iter().enumerate() {
        println!();
        let to = action
            .to
            .map(|to| format!(", to {}", format::bb(to)))
            .unwrap_or_default();
        println!(
            "{}{to}: {} of the range, each class's percent",
            action.token,
            share(frequency(k))
        );
        let cells: Vec<Option<String>> = (0..NUM_CLASSES)
            .map(|c| (range[c] > 0.0).then(|| format!("{:.0}", 100.0 * node.strategy[c][k])))
            .collect();
        for line in format::grid(&cells, 4) {
            println!("{line}");
        }
    }

    if let (Some(path), Some(side), Some(token)) = (&args.against, args.side, &args.action) {
        let k = node
            .actions
            .iter()
            .position(|a| &a.token == token)
            .ok_or_else(|| {
                let tokens: Vec<String> = node.actions.iter().map(|a| a.token.clone()).collect();
                anyhow!(
                    "`{token}` is not an action here; the actions are {}",
                    tokens.join(", ")
                )
            })?;
        let ranges = RangeFile::load(path)
            .with_context(|| format!("could not read the range file {}", path.display()))?;
        let (label, chart) = match side {
            Side::Oop => ("oop", &ranges.oop),
            Side::Ip => ("ip", &ranges.ip),
        };
        // Each class's weight in the chart: the mean over its combos.
        let weight: Vec<f64> = (0..NUM_CLASSES)
            .map(|c| {
                let class = HandClass::from_index(c);
                let sum: f64 = class
                    .combos()
                    .map(|combo| f64::from(chart.range.weight(combo)))
                    .sum();
                sum / class.num_combos() as f64
            })
            .collect();
        let theirs = if mass > 0.0 {
            (0..NUM_CLASSES).map(|c| range[c] * weight[c]).sum::<f64>() / mass
        } else {
            0.0
        };
        let ours = frequency(k);
        println!();
        field(
            "Against",
            format!(
                "the {label} range, {}, of {}: {} of the range takes `{token}` here and the file \
                 holds {}, {:+.1} points apart",
                chart.position,
                path.display(),
                share(ours),
                share(theirs),
                100.0 * (ours - theirs)
            ),
        );
        println!();
        println!("`{token}` here less the file's range, each class's points");
        let cells: Vec<Option<String>> = (0..NUM_CLASSES)
            .map(|c| {
                (range[c] > 0.0)
                    .then(|| format!("{:+.0}", 100.0 * (node.strategy[c][k] - weight[c])))
            })
            .collect();
        for line in format::grid(&cells, 5) {
            println!("{line}");
        }
    }
    Ok(())
}

/// The game a strategy file records, or that it records none.
fn game(game: Option<&GameIdentity>) -> String {
    match game {
        Some(game) => game.to_string(),
        None => "not recorded: the file was written before strategy files recorded their game"
            .to_string(),
    }
}
