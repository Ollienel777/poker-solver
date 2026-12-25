//! `solver estimate-preflop`: prints the size of a config's abstracted game, the preflop tree
//! with a postflop tree under each flop, one for all the flops of the same players, pot and
//! stack, and the memory a preflop solve of it would need, item by item, and whether
//! `solve-preflop` would refuse it, without building the game.
//!
//! As `solver estimate` does for a postflop spot, a refusal is the answer the command was asked
//! for, not an error: it prints it and exits with 0.

use anyhow::Result;
use clap::Args as ClapArgs;
use pk_game::Street;
use pk_preflop::GameSize;

use crate::format::{bytes, field, list, thousands};
use crate::limits::parse_gigabytes;
use crate::preflop_input::{self, GameArgs};

/// The options of `solver estimate-preflop`.
#[derive(Debug, ClapArgs)]
pub struct Args {
    #[command(flatten)]
    pub game: GameArgs,

    /// Say a solve would be refused if its memory estimate is over this many gigabytes (10^9
    /// bytes)
    #[arg(long, value_name = "GB", default_value = "10", value_parser = parse_gigabytes)]
    pub max_memory: u64,
}

pub fn run(args: &Args) -> Result<()> {
    let input = preflop_input::load_config(&args.game.config)?;
    let config = &input.config;
    let (buckets, assumed) = preflop_input::bucket_counts(&args.game.buckets);
    let size = GameSize::of(config, buckets)?;

    field(
        "Config",
        format!(
            "{}, from {}: {}",
            config.name,
            input.path.display(),
            config.description
        ),
    );
    match assumed {
        None => field(
            "Buckets",
            format!(
                "{} on the flop, {} on the turn and {} on the river, from the files in {}",
                buckets[0],
                buckets[1],
                buckets[2],
                args.game.buckets.display()
            ),
        ),
        Some(note) => field("Buckets", note),
    }
    let preflop = &size.preflop;
    let flops: usize = preflop.flops.iter().sum();
    field(
        "Preflop",
        format!(
            "{} decisions with {} actions; {} folds, {} all-ins and {} flops",
            thousands(preflop.player as u64),
            thousands(preflop.actions as u64),
            thousands(preflop.folds as u64),
            thousands(preflop.all_ins as u64),
            thousands(flops as u64)
        ),
    );
    let by_players: Vec<String> = (2..preflop.flops.len())
        .filter(|&players| preflop.flops[players] > 0)
        .map(|players| {
            let count = thousands(preflop.flops[players] as u64);
            match players {
                2 => format!("{count} heads-up"),
                players => format!("{count} {players}-way"),
            }
        })
        .collect();
    if !by_players.is_empty() {
        field("Flops", list(&by_players));
    }
    let streets: Vec<String> = Street::ALL
        .iter()
        .map(|&street| {
            let counts = size.postflop.street(street);
            format!(
                "{} decisions on the {street}",
                thousands(counts.player as u64)
            )
        })
        .collect();
    field(
        "Postflop",
        format!(
            "{} distinct trees, shared by the {} flops; {}",
            thousands(size.trees as u64),
            thousands(size.lines),
            list(&streets)
        ),
    );
    field(
        "Game",
        format!(
            "{} nodes; {} regrets and {} strategy sums",
            thousands(size.nodes),
            thousands(size.regrets),
            thousands(size.strategy)
        ),
    );
    println!();
    println!("Memory a preflop solve would need, estimated before anything is allocated:");
    let memory = size.memory();
    print!("{memory}");
    println!();
    if memory.total() > args.max_memory {
        println!(
            "A solve would be refused: the game needs {}, more than the limit of {}.",
            bytes(memory.total()),
            bytes(args.max_memory)
        );
        println!(
            "To solve it, use fewer buckets, or raise --max-memory if the machine has the memory."
        );
    } else {
        println!(
            "A solve would run: the game needs {}, under the limit of {}.",
            bytes(memory.total()),
            bytes(args.max_memory)
        );
    }
    Ok(())
}
