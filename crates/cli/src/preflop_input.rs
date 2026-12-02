//! What the preflop commands share: the config, named or by its file, and the bucket files the
//! game is played on.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Args;
use pk_abstraction::buckets::DEFAULT_BUCKETS;
use pk_game::{GameConfig, Street};
use pk_preflop::{BucketFiles, CardAbstraction};

/// The options that name the game: its config and its bucket files.
#[derive(Debug, Clone, Args)]
pub struct GameArgs {
    /// The config: a name such as `a` or `hu`, read from `configs/<name>.toml`, or a file
    #[arg(long, value_name = "CONFIG")]
    pub config: String,

    /// The folder of the bucket files, `flop.pkb`, `turn.pkb` and `river.pkb`, that
    /// `solver build-buckets` writes
    #[arg(long, value_name = "FOLDER", default_value = "buckets")]
    pub buckets: PathBuf,
}

/// A config and the file it came from.
pub struct ConfigInput {
    pub config: GameConfig,
    pub path: PathBuf,
}

/// Loads the config that `--config` names: the file itself if it exists, or else
/// `configs/<name>.toml` under the current folder.
pub fn load_config(name: &str) -> Result<ConfigInput> {
    let given = Path::new(name);
    let path = if given.is_file() {
        given.to_path_buf()
    } else {
        Path::new("configs").join(format!("{}.toml", name.to_ascii_lowercase()))
    };
    let config = GameConfig::load(&path).with_context(|| {
        format!(
            "could not load the config `{name}` from {}; give a config's name, such as `a`, or a \
             config file",
            path.display()
        )
    })?;
    Ok(ConfigInput { config, path })
}

/// The bucket counts of the flop, the turn and the river: the files' if `folder` holds them,
/// and otherwise the default, with a note saying so.
pub fn bucket_counts(folder: &Path) -> ([usize; 3], Option<String>) {
    match BucketFiles::open(folder) {
        Ok(files) => (
            [Street::Flop, Street::Turn, Street::River].map(|street| files.buckets(street)),
            None,
        ),
        Err(error) => (
            [DEFAULT_BUCKETS; 3],
            Some(format!(
                "{DEFAULT_BUCKETS} a street, the default, assumed because the files could not be \
                 read: {error}"
            )),
        ),
    }
}
