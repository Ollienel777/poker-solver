//! Checkpoints: a solve's whole state in a file, written so that a run killed at any moment
//! resumes from the last one written whole.
//!
//! # The file
//!
//! A checkpoint is `checkpoint-NNNNNNNNNNNN.pkc` in the checkpoint folder, `N` the iterations
//! it holds, twelve digits. It is a header of [`HEADER_BYTES`] bytes, all little-endian, then a
//! body:
//!
//! | Bytes | Holds |
//! | --- | --- |
//! | 0..8 | the magic `PKPRECKP` |
//! | 8..12 | the format version, [`FORMAT_VERSION`] |
//! | 12..16 | zero |
//! | 16..24 | the config's hash ([`config_hash`]) |
//! | 24..32 | the game's hash ([`game_hash`]) |
//! | 32..40 | the card abstraction's fingerprint |
//! | 40..72 | the solve's parameters: seed, `discount_every`, `discount_epochs`, `strategy_interval` |
//! | 72..80 | the iterations run |
//! | 80..88 | the seconds the solve has run, an `f64` |
//! | 88..96 | the regrets' count |
//! | 96..104 | the strategy sums' count |
//! | 104..112 | the body's length, compressed |
//! | 112..120 | the FNV-1a hash of the body, uncompressed |
//! | 120..128 | zero |
//!
//! The body is one zstd frame, with its checksum, of every regret as an `i32` and then every
//! strategy sum as an `f64`, in the game's row order. The generator needs no state: an
//! iteration's draws follow from the seed and its number (DECISIONS P107).
//!
//! # Writing
//!
//! [`save`] writes the file under a temporary name, `.checkpoint-NNNNNNNNNNNN.pkc.tmp`, syncs it
//! to disk, and renames it to its name, so that a file with a checkpoint's name is always whole.
//! Then it removes all but the newest [`KEEP`] checkpoints, and any temporary file left by a run
//! killed while writing.
//!
//! The body is streamed: the regrets and strategy sums go from the solver through the hash and
//! the zstd encoder [`CHUNK_BYTES`] at a time, and the header, whose length and hash are known
//! only at the end, is written last over room left for it. A resume streams the other way, from
//! the decoder straight into the solver's cells. Neither holds a copy of the solver's state, so
//! a checkpoint adds a chunk and zstd's own working memory to the solve's, whatever its size.
//!
//! # Resuming
//!
//! [`resume`] reads the checkpoints in the folder, newest first, and loads the first that is
//! whole into the solver. A file that is damaged, whose header or body does not read or hash as
//! it should, is skipped, and the skip is reported; the solver is cleared of whatever part of it
//! was loaded before the damage showed. A file of another config, game, abstraction or set of
//! parameters is refused, by its header, with an error that names what differs: a resumed run
//! must be the run that was stopped (DECISIONS P109).

use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use thiserror::Error;

use pk_game::{AbstractOutcome, ForcedBetKind, GameConfig, StreetSizing};

use crate::abstraction::{FNV_OFFSET, fnv1a};
use crate::game::{Game, Node, Round, TerminalKind};
use crate::solve::{SolveParams, Solver};

pub const MAGIC: [u8; 8] = *b"PKPRECKP";

pub const FORMAT_VERSION: u32 = 1;

pub const HEADER_BYTES: usize = 128;

/// The checkpoints kept in a folder.
pub const KEEP: usize = 2;

/// The zstd level of the body: fast, since a checkpoint is written while the solve waits.
const LEVEL: i32 = 3;

/// The bytes of body a checkpoint passes through the hash and zstd at a time, a whole number of
/// regrets and of strategy sums.
pub const CHUNK_BYTES: usize = 1 << 16;

#[derive(Debug, Error)]
pub enum CheckpointError {
    #[error("could not {action} {}: {source}", .path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(
        "{} is a checkpoint of another {what}; resume it with the {what} it was written with, \
         or give another --checkpoint-dir",
        .path.display()
    )]
    Mismatch { path: PathBuf, what: &'static str },
    #[error("{} does not read as a checkpoint: {why}", .path.display())]
    Unreadable { path: PathBuf, why: String },
    #[error(
        "{} is a checkpoint of another game than config {name}: its header's config hash is \
         {file:016x} and config {name}'s is {config:016x}, so the stacks, forced bets, rake, or \
         preflop or abstract postflop sizes differ; the strategy beside it is not this config's",
        .path.display()
    )]
    OtherGame {
        path: PathBuf,
        name: String,
        file: u64,
        config: u64,
    },
}

/// What a checkpoint's header holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    pub config: u64,
    pub game: u64,
    pub abstraction: u64,
    pub params: SolveParams,
    pub iterations: u64,
    pub seconds: f64,
    pub regrets: u64,
    pub strategy: u64,
    pub body_length: u64,
    pub body_hash: u64,
}

impl Header {
    fn to_bytes(self) -> [u8; HEADER_BYTES] {
        let mut bytes = [0u8; HEADER_BYTES];
        bytes[0..8].copy_from_slice(&MAGIC);
        bytes[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        let words = [
            self.config,
            self.game,
            self.abstraction,
            self.params.seed,
            self.params.discount_every,
            self.params.discount_epochs,
            self.params.strategy_interval,
            self.iterations,
            self.seconds.to_bits(),
            self.regrets,
            self.strategy,
            self.body_length,
            self.body_hash,
        ];
        for (at, word) in (16..).step_by(8).zip(words) {
            bytes[at..at + 8].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    fn from_bytes(bytes: &[u8]) -> Option<Header> {
        if bytes.len() < HEADER_BYTES || bytes[0..8] != MAGIC {
            return None;
        }
        if u32::from_le_bytes(bytes[8..12].try_into().ok()?) != FORMAT_VERSION {
            return None;
        }
        let word = |i: usize| u64::from_le_bytes(bytes[16 + 8 * i..24 + 8 * i].try_into().unwrap());
        Some(Header {
            config: word(0),
            game: word(1),
            abstraction: word(2),
            params: SolveParams {
                seed: word(3),
                discount_every: word(4),
                discount_epochs: word(5),
                strategy_interval: word(6),
            },
            iterations: word(7),
            seconds: f64::from_bits(word(8)),
            regrets: word(9),
            strategy: word(10),
            body_length: word(11),
            body_hash: word(12),
        })
    }
}

/// A hash of everything in a config that the preflop game depends on: the table, the stacks,
/// the forced bets, the rake and the preflop and abstract sizes. The name, the description and
/// the exact solver's `[postflop]` are left out.
pub fn config_hash(config: &GameConfig) -> u64 {
    let mut hash = FNV_OFFSET;
    let mut words = |values: &[u64]| {
        for value in values {
            hash = fnv1a(hash, &value.to_le_bytes());
        }
    };
    words(&[config.players as u64, u64::from(config.stack)]);
    for bet in &config.forced_bets {
        let kind = match bet.kind {
            ForcedBetKind::Blind => 0,
            ForcedBetKind::Ante => 1,
        };
        words(&[
            bet.position.name().len() as u64,
            u64::from(bet.amount),
            kind,
        ]);
        words(&[fnv1a(FNV_OFFSET, bet.position.name().as_bytes())]);
    }
    let rake = &config.rake;
    words(&[
        rake.percent.to_bits(),
        u64::from(rake.cap),
        u64::from(rake.no_flop_no_drop),
    ]);
    let preflop = &config.preflop;
    words(&[
        preflop.open.to_bits(),
        preflop.open_sb.to_bits(),
        preflop.threebet_ip.to_bits(),
        preflop.threebet_oop.to_bits(),
        preflop.fourbet.to_bits(),
        preflop.allin_threshold.to_bits(),
        preflop.limps as u64,
        preflop.iso_per_limper.to_bits(),
        u64::from(preflop.max_raises),
    ]);
    let sizing = &config.abstract_postflop;
    let street = |s: &StreetSizing| -> Vec<u64> {
        let mut values = vec![s.bets.len() as u64];
        values.extend(s.bets.iter().map(|b| b.to_bits()));
        values.push(s.raises.len() as u64);
        values.extend(s.raises.iter().map(|r| r.to_bits()));
        values.push(u64::from(s.allin));
        values
    };
    words(&street(&sizing.heads_up().flop));
    words(&street(&sizing.multiway));
    words(&[
        u64::from(sizing.max_raises),
        sizing.allin_threshold.to_bits(),
    ]);
    hash
}

/// A hash of the game's nodes, children, terminals and lines, with the rows they own: of its
/// layout with each postflop tree once, shared by the lines that reach it (DECISIONS D28,
/// P111), so that a checkpoint of a game laid out otherwise is refused as another game's.
pub fn game_hash(game: &Game) -> u64 {
    let mut hash = FNV_OFFSET;
    let mut word = |value: u64| hash = fnv1a(hash, &value.to_le_bytes());
    word(game.nodes().len() as u64);
    for node in game.nodes() {
        match node {
            Node::Decision(d) => {
                let round = match d.round {
                    Round::Preflop => 0,
                    Round::Flop => 1,
                    Round::Turn => 2,
                    Round::River => 3,
                };
                word(round);
                word(u64::from(d.actor));
                word(u64::from(d.actions));
                word(d.regrets);
                word(d.strategy);
                for &child in game.children(d) {
                    word(u64::from(child));
                }
            }
            Node::Chance { child } => {
                word(4);
                word(u64::from(*child));
            }
            Node::Terminal { index } => {
                let terminal = game.terminal(*index);
                word(5);
                word(match terminal.kind {
                    TerminalKind::Fold { winner } => u64::from(winner),
                    TerminalKind::Showdown => 255,
                });
                word(u64::from(terminal.raked));
                word(u64::from(terminal.in_hand));
                for &chips in &terminal.put_in {
                    word(u64::from(chips));
                }
            }
            Node::Flop { line, child } => {
                let line = game.line(*line);
                word(6);
                word(u64::from(*child));
                word(u64::from(line.players));
                for &seat in &line.seats {
                    word(u64::from(seat));
                }
                for &chips in &line.put_in {
                    word(u64::from(chips));
                }
            }
            Node::PostflopTerminal { index } => {
                let terminal = game.postflop_terminal(*index);
                word(7);
                word(match terminal.outcome {
                    AbstractOutcome::Fold { winner } => u64::from(winner),
                    AbstractOutcome::Showdown => 255,
                });
                word(u64::from(terminal.in_hand));
                for &chips in &terminal.put_in {
                    word(u64::from(chips));
                }
            }
        }
    }
    word(
        game.buckets()
            .iter()
            .fold(0, |sum, &b| sum * 65_537 + b as u64),
    );
    hash
}

/// The file name of the checkpoint at `iterations`.
pub fn file_name(iterations: u64) -> String {
    format!("checkpoint-{iterations:012}.pkc")
}

fn io(action: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> CheckpointError {
    let path = path.to_path_buf();
    move |source| CheckpointError::Io {
        action,
        path,
        source,
    }
}

/// Writes the body, each cell's little-endian bytes in the game's order, through `out` a chunk
/// at a time; returns the FNV-1a hash of the bytes written.
fn write_body(solver: &Solver, out: &mut impl Write) -> std::io::Result<u64> {
    let (regrets, strategy) = solver.cells();
    let mut hash = FNV_OFFSET;
    let mut chunk = Vec::with_capacity(CHUNK_BYTES);
    for cells in regrets.chunks(CHUNK_BYTES / 4) {
        chunk.clear();
        for cell in cells {
            chunk.extend_from_slice(&cell.load(Ordering::Relaxed).to_le_bytes());
        }
        hash = fnv1a(hash, &chunk);
        out.write_all(&chunk)?;
    }
    for cells in strategy.chunks(CHUNK_BYTES / 8) {
        chunk.clear();
        for cell in cells {
            chunk.extend_from_slice(&cell.load(Ordering::Relaxed).to_le_bytes());
        }
        hash = fnv1a(hash, &chunk);
        out.write_all(&chunk)?;
    }
    Ok(hash)
}

/// Writes the solver's state to a checkpoint in `dir`, made if missing, as the
/// [module documentation](self#writing) describes; `elapsed` is the time the solve has run in
/// all. Returns the file's path.
pub fn save(solver: &Solver, dir: &Path, elapsed: Duration) -> Result<PathBuf, CheckpointError> {
    fs::create_dir_all(dir).map_err(io("make the folder", dir))?;
    let name = file_name(solver.iterations());
    let path = dir.join(&name);
    let temporary = dir.join(format!(".{name}.tmp"));
    {
        let write = io("write", &temporary);
        let mut file = File::create(&temporary).map_err(io("write", &temporary))?;
        // Room for the header, written once the body's length and hash are known.
        file.write_all(&[0; HEADER_BYTES])
            .map_err(io("write", &temporary))?;
        let mut encoder = zstd::Encoder::new(BufWriter::new(file), LEVEL)
            .map_err(io("compress for", &temporary))?;
        encoder
            .include_checksum(true)
            .map_err(io("compress for", &temporary))?;
        let body_hash = write_body(solver, &mut encoder).map_err(io("write", &temporary))?;
        let mut file = encoder
            .finish()
            .map_err(io("write", &temporary))?
            .into_inner()
            .map_err(|error| error.into_error())
            .map_err(io("write", &temporary))?;
        let length = file.stream_position().map_err(io("write", &temporary))?;
        let game = solver.game();
        let header = Header {
            config: config_hash(game.config()),
            game: game_hash(game),
            abstraction: solver.abstraction().fingerprint(),
            params: solver.params(),
            iterations: solver.iterations(),
            seconds: elapsed.as_secs_f64(),
            regrets: game.regrets_len(),
            strategy: game.strategy_len(),
            body_length: length - HEADER_BYTES as u64,
            body_hash,
        };
        file.seek(SeekFrom::Start(0))
            .and_then(|_| file.write_all(&header.to_bytes()))
            .map_err(write)?;
        file.sync_all().map_err(io("sync", &temporary))?;
    }
    fs::rename(&temporary, &path).map_err(io("rename", &temporary))?;
    // On Unix a rename is only durable once the folder is synced; Windows cannot open a folder
    // as a file, and its rename is written through.
    #[cfg(unix)]
    {
        if let Ok(folder) = File::open(dir) {
            let _ = folder.sync_all();
        }
    }
    let checkpoints = list(dir)?;
    for (_, old) in checkpoints.iter().skip(KEEP) {
        fs::remove_file(old).map_err(io("remove", old))?;
    }
    for entry in fs::read_dir(dir).map_err(io("read", dir))? {
        let entry = entry.map_err(io("read", dir))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".checkpoint-")
            && name.ends_with(".pkc.tmp")
            && entry.path() != temporary
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(path)
}

/// The checkpoints in `dir` by their names, newest first, with the iterations each name gives.
pub fn list(dir: &Path) -> Result<Vec<(u64, PathBuf)>, CheckpointError> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).map_err(io("read", dir))? {
        let entry = entry.map_err(io("read", dir))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(digits) = name
            .strip_prefix("checkpoint-")
            .and_then(|rest| rest.strip_suffix(".pkc"))
        else {
            continue;
        };
        if let Ok(iterations) = digits.parse::<u64>() {
            found.push((iterations, entry.path()));
        }
    }
    found.sort_by_key(|&(iterations, _)| std::cmp::Reverse(iterations));
    Ok(found)
}

/// Reads the header of the checkpoint at `path`, and nothing else of it.
pub fn read_header(path: &Path) -> Result<Header, CheckpointError> {
    let mut file = File::open(path).map_err(io("open", path))?;
    let mut head = [0; HEADER_BYTES];
    let unreadable = || CheckpointError::Unreadable {
        path: path.to_path_buf(),
        why: "its header is not a checkpoint's".to_string(),
    };
    file.read_exact(&mut head).map_err(|_| unreadable())?;
    Header::from_bytes(&head).ok_or_else(unreadable)
}

/// What [`check_beside`] found.
#[derive(Debug, Clone, PartialEq)]
pub enum Beside {
    /// The checkpoint at this path is of the config's game.
    Checked(PathBuf),
    /// No checkpoint of those iterations is in the folder, so the game was not checked.
    Missing(PathBuf),
}

/// Checks that the checkpoint of `iterations` in `dir`, the one a solve wrote beside its
/// strategy file of the same iterations (DECISIONS P109, P110), is of `config`'s game: its
/// header's config hash ([`config_hash`]) must be `config`'s. That hash covers the table, the
/// stacks, the forced bets (antes and straddles included), the rake and the preflop and
/// abstract postflop sizes, so a strategy solved under another rake or abstraction is refused
/// though its preflop tree is the same (DECISIONS P113). The game's own hash ([`game_hash`])
/// is not compared: it folds in the solve's bucket counts, which the header does not record.
/// A folder with no such checkpoint is [`Beside::Missing`]; a header that does not read is an
/// error.
pub fn check_beside(
    config: &GameConfig,
    dir: &Path,
    iterations: u64,
) -> Result<Beside, CheckpointError> {
    let path = dir.join(file_name(iterations));
    if !path.is_file() {
        return Ok(Beside::Missing(path));
    }
    let header = read_header(&path)?;
    let expected = config_hash(config);
    if header.config != expected {
        return Err(CheckpointError::OtherGame {
            path,
            name: config.name.clone(),
            file: header.config,
            config: expected,
        });
    }
    Ok(Beside::Checked(path))
}

/// A checkpoint that was loaded, and the newer ones skipped as damaged.
#[derive(Debug, Clone, PartialEq)]
pub struct Resumed {
    pub path: PathBuf,
    pub iterations: u64,
    /// The time the solve had run when the checkpoint was written.
    pub elapsed: Duration,
    /// Each newer checkpoint skipped, with why.
    pub skipped: Vec<(PathBuf, String)>,
}

/// What reading a checkpoint into a solver came to.
enum Loaded {
    /// The whole file, now in the solver.
    Whole(Header),
    /// A damaged file, and why; the solver may hold part of it.
    Damaged(String),
    /// A whole header of another run, and what differs; the solver is untouched.
    Other(&'static str),
}

/// Reads the checkpoint at `path` into `solver`, a chunk at a time, if its header is whole and
/// of this run.
fn load(solver: &Solver, path: &Path) -> Result<Loaded, CheckpointError> {
    let mut file = File::open(path).map_err(io("open", path))?;
    let length = file.metadata().map_err(io("read", path))?.len();
    let mut head = [0; HEADER_BYTES];
    if file.read_exact(&mut head).is_err() {
        return Ok(Loaded::Damaged(
            "its header is not a checkpoint's".to_string(),
        ));
    }
    let Some(header) = Header::from_bytes(&head) else {
        return Ok(Loaded::Damaged(
            "its header is not a checkpoint's".to_string(),
        ));
    };
    let body = length - HEADER_BYTES as u64;
    if body != header.body_length {
        return Ok(Loaded::Damaged(format!(
            "it is cut short: {body} bytes of body where its header says {}",
            header.body_length
        )));
    }
    let game = solver.game();
    let what = if header.config != config_hash(game.config()) {
        Some("config")
    } else if header.game != game_hash(game)
        || header.regrets != game.regrets_len()
        || header.strategy != game.strategy_len()
    {
        Some("game")
    } else if header.abstraction != solver.abstraction().fingerprint() {
        Some("card abstraction")
    } else if header.params != solver.params() {
        Some("set of solve parameters (seed, epochs or strategy interval)")
    } else {
        None
    };
    if let Some(what) = what {
        return Ok(Loaded::Other(what));
    }

    let mut decoder = match zstd::Decoder::new(file) {
        Ok(decoder) => decoder,
        Err(error) => {
            return Ok(Loaded::Damaged(format!(
                "its body does not decompress: {error}"
            )));
        }
    };
    let damaged = |error: std::io::Error| {
        Loaded::Damaged(format!("its body does not decompress whole: {error}"))
    };
    let (regrets, strategy) = solver.cells();
    let mut hash = FNV_OFFSET;
    let mut chunk = vec![0; CHUNK_BYTES];
    for cells in regrets.chunks(CHUNK_BYTES / 4) {
        let bytes = &mut chunk[..4 * cells.len()];
        if let Err(error) = decoder.read_exact(bytes) {
            return Ok(damaged(error));
        }
        hash = fnv1a(hash, bytes);
        for (cell, value) in cells.iter().zip(bytes.as_chunks::<4>().0) {
            cell.store(i32::from_le_bytes(*value), Ordering::Relaxed);
        }
    }
    for cells in strategy.chunks(CHUNK_BYTES / 8) {
        let bytes = &mut chunk[..8 * cells.len()];
        if let Err(error) = decoder.read_exact(bytes) {
            return Ok(damaged(error));
        }
        hash = fnv1a(hash, bytes);
        for (cell, value) in cells.iter().zip(bytes.as_chunks::<8>().0) {
            cell.store(u64::from_le_bytes(*value), Ordering::Relaxed);
        }
    }
    // The frame must end here, its checksum read and right.
    match decoder.read(&mut chunk[..1]) {
        Ok(0) => {}
        Ok(_) => {
            return Ok(Loaded::Damaged(
                "its body is longer than its header says".to_string(),
            ));
        }
        Err(error) => return Ok(damaged(error)),
    }
    if hash != header.body_hash {
        return Ok(Loaded::Damaged(
            "its body does not match its hash".to_string(),
        ));
    }
    Ok(Loaded::Whole(header))
}

/// Loads the newest whole checkpoint in `dir` into `solver`, as the
/// [module documentation](self#resuming) describes. `None` if the folder holds none whole, and
/// then the solver is as [`Solver::new`] left it.
pub fn resume(solver: &mut Solver, dir: &Path) -> Result<Option<Resumed>, CheckpointError> {
    let mut skipped = Vec::new();
    for (_, path) in list(dir)? {
        match load(solver, &path)? {
            Loaded::Whole(header) => {
                solver.set_iterations(header.iterations);
                return Ok(Some(Resumed {
                    path,
                    iterations: header.iterations,
                    elapsed: Duration::from_secs_f64(header.seconds.max(0.0)),
                    skipped,
                }));
            }
            Loaded::Damaged(reason) => {
                solver.clear();
                skipped.push((path, reason));
            }
            Loaded::Other(what) => return Err(CheckpointError::Mismatch { path, what }),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
