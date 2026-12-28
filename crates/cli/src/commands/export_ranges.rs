//! `solver export-ranges`: writes the range files a preflop strategy gives the lines that reach
//! a heads-up flop (ARCHITECTURE, Output; DECISIONS P113).
//!
//! The formations come from the config's preflop tree, named by `pk_preflop::formation`; the
//! ranges from a strategy file that `solve-preflop` wrote, `--strategy` or the newest in
//! `--checkpoint-dir`, read a decision at a time. Each file is `<out>/<config>/<name>.toml`,
//! checked against the config before it is written. `--list` prints the formations without a
//! strategy.
//!
//! What is checked of the strategy's game: on every path, that the file names the config and
//! matches its preflop tree decision for decision, each raise's `to` included; and that the
//! config hash the file records of its game is the config's. That hash covers the stacks,
//! forced bets, rake and preflop and abstract postflop sizes, so a file of another game is
//! refused whether it is read from `--strategy` or `--checkpoint-dir` (DECISIONS P113). A file
//! written before strategy files recorded their game is checked, under `--checkpoint-dir`, by
//! the config hash of the checkpoint of the same iterations beside it, a mismatch an error and a
//! missing checkpoint a warning; from a bare `--strategy`, it gets the warning that its game
//! cannot be checked further.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use clap::Args as ClapArgs;
use pk_game::PreflopTree;
use pk_preflop::checkpoint::{Beside, check_beside};
use pk_preflop::{Formation, StrategyFile, formations, reach_from};

use crate::format::{bb, field, share, thousands};
use crate::preflop_input::load_config;

/// The options of `solver export-ranges`.
#[derive(Debug, ClapArgs)]
pub struct Args {
    /// The config: a name such as `a` or `hu`, read from `configs/<name>.toml`, or a file
    #[arg(long, value_name = "CONFIG")]
    pub config: String,

    /// A formation to export, such as `BTN_vs_BB_SRP` or `BB_vs_SB_3BP_2`; may be given more
    /// than once
    #[arg(
        long,
        value_name = "NAME",
        required_unless_present_any = ["all", "list"],
        conflicts_with_all = ["all", "list"]
    )]
    pub formation: Vec<String>,

    /// Export every formation the strategy reaches
    #[arg(long, conflicts_with = "list")]
    pub all: bool,

    /// List the config's formations, each with its line, pot and stack, and export nothing
    #[arg(long, conflicts_with_all = ["strategy", "checkpoint_dir"])]
    pub list: bool,

    /// The strategy file, `strategy-<iterations>.json.zst` or a plain `.json` one
    #[arg(long, value_name = "FILE", conflicts_with = "checkpoint_dir")]
    pub strategy: Option<PathBuf>,

    /// A solve's checkpoint folder, whose newest strategy file is read
    #[arg(long, value_name = "FOLDER")]
    pub checkpoint_dir: Option<PathBuf>,

    /// The folder the files go in, under a folder named for the config
    #[arg(long, value_name = "FOLDER", default_value = "runs/ranges")]
    pub out: PathBuf,
}

pub fn run(args: &Args) -> Result<()> {
    let input = load_config(&args.config)?;
    let config = &input.config;
    let tree = PreflopTree::build(config, PreflopTree::DEFAULT_MAX_NODES)
        .with_context(|| format!("could not build the preflop tree of config {}", config.name))?;
    let all = formations(config, &tree)?;

    field(
        "Config",
        format!("{}, from {}", config.name, input.path.display()),
    );
    if args.list {
        field(
            "Formations",
            format!(
                "{} lines reach a heads-up flop",
                thousands(all.len() as u64)
            ),
        );
        println!();
        for formation in &all {
            println!("{}", describe(formation));
        }
        return Ok(());
    }

    let selected: Vec<Formation> = if args.all {
        all.clone()
    } else {
        args.formation
            .iter()
            .map(|name| {
                all.iter()
                    .find(|f| f.name.eq_ignore_ascii_case(name))
                    .cloned()
                    .ok_or_else(|| {
                        anyhow!(
                            "config {} has no formation `{name}`; `solver export-ranges --config \
                             {} --list` lists its {} formations",
                            config.name,
                            args.config,
                            thousands(all.len() as u64)
                        )
                    })
            })
            .collect::<Result<_>>()?
    };

    let path = match (&args.strategy, &args.checkpoint_dir) {
        (Some(path), _) => path.clone(),
        (None, Some(dir)) => StrategyFile::newest_in(dir)?.ok_or_else(|| {
            anyhow!(
                "{} holds no strategy file; solve-preflop writes one beside each checkpoint",
                dir.display()
            )
        })?,
        (None, None) => bail!("give the strategy: --strategy FILE or --checkpoint-dir FOLDER"),
    };
    let (reach, source) = reach_from(config, &tree, &selected, &path)?;
    field(
        "Strategy",
        format!(
            "{} iterations, seed {}, from {}",
            thousands(source.iterations),
            source.seed,
            path.display()
        ),
    );
    // The strategy file names its config and matches its preflop tree, raise amounts included,
    // and if it records its game, that game's config hash is the config's (all checked by
    // `reach_from`). A file written before files recorded their game is checked further only by
    // the config hash of the checkpoint beside it, when there is one.
    if let Some(game) = &source.game {
        field(
            "Game",
            format!(
                "checked: the strategy file records config hash {:016x}, config {}'s",
                game.config_hash, config.name
            ),
        );
    } else {
        let beside = match &args.checkpoint_dir {
            Some(dir) => Some(check_beside(config, dir, source.iterations)?),
            None => None,
        };
        match beside {
            Some(Beside::Checked(checkpoint)) => field(
                "Game",
                format!(
                    "checked: the strategy file records no game hash, and the config hash of {} \
                     is config {}'s",
                    checkpoint.display(),
                    config.name
                ),
            ),
            Some(Beside::Missing(checkpoint)) => field(
                "Game",
                format!(
                    "warning: the strategy file records no game hash and {} is not there, so \
                     the strategy's game cannot be checked beyond its preflop tree and raise \
                     amounts: a strategy solved under another rake, antes or abstract postflop \
                     sizes is not refused",
                    checkpoint.display()
                ),
            ),
            None => field(
                "Game",
                "warning: the strategy file records no game hash, as files written before they \
                 recorded one do not, so its game cannot be checked beyond its preflop tree and \
                 raise amounts: a strategy solved under another rake, antes or abstract postflop \
                 sizes is not refused; --checkpoint-dir checks it against the checkpoint beside \
                 it",
            ),
        }
    }

    let files: Vec<_> = selected
        .iter()
        .zip(&reach)
        .map(|(formation, reach)| {
            (
                formation,
                reach,
                formation.range_file(config, reach, &source),
            )
        })
        .collect();
    if !args.all
        && let Some((formation, _, _)) = files.iter().find(|(_, _, file)| file.is_none())
    {
        bail!(
            "the strategy never reaches `{}` ({}), so it has no ranges to export",
            formation.name,
            formation.line
        );
    }

    let dir = args.out.join(config.name.to_ascii_lowercase());
    refuse_reference(&dir)?;
    fs::create_dir_all(&dir).with_context(|| format!("could not make {}", dir.display()))?;
    let written = files.iter().filter(|(_, _, file)| file.is_some()).count();
    field(
        "Out",
        format!(
            "{} range files in {}, {} lines skipped that the strategy never reaches",
            thousands(written as u64),
            dir.display(),
            thousands((files.len() - written) as u64)
        ),
    );
    println!();
    for (formation, reach, file) in &files {
        let Some(file) = file else {
            continue;
        };
        file.check(config)
            .with_context(|| format!("the range file of `{}` does not check", formation.name))?;
        let target = dir.join(format!("{}.toml", formation.name));
        fs::write(&target, file.to_toml())
            .with_context(|| format!("could not write {}", target.display()))?;
        println!("{}, reached {}", describe(formation), share(reach.reach));
    }
    Ok(())
}

/// A formation on one line: its name, pot, stack and line.
fn describe(formation: &Formation) -> String {
    format!(
        "{}: {} pot, {} behind, `{}`",
        formation.name,
        bb(formation.pot),
        bb(formation.effective_stack),
        formation.line
    )
}

/// Refuses a folder inside the repository's `reference/`, whose range files are recorded by
/// hand. That folder is told by where it is, a `reference` beside a `configs` folder, found by
/// walking up from `dir` once it is resolved, so the working directory does not matter.
fn refuse_reference(dir: &Path) -> Result<()> {
    // The deepest folder of `dir` that exists, resolved, and the rest of `dir` after it.
    let mut existing = dir.to_path_buf();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_os_string());
                existing = if parent.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    parent.to_path_buf()
                };
            }
            _ => bail!("could not resolve {}", dir.display()),
        }
    }
    let mut resolved = fs::canonicalize(&existing)
        .with_context(|| format!("could not resolve {}", existing.display()))?;
    resolved.extend(rest.iter().rev());
    let inside = resolved.ancestors().any(|folder| {
        folder.file_name().is_some_and(|name| name == "reference")
            && folder
                .parent()
                .is_some_and(|parent| parent.join("configs").is_dir())
    });
    if inside {
        bail!(
            "{} is inside reference/, which holds hand-recorded ranges only; give another --out",
            dir.display()
        );
    }
    Ok(())
}
