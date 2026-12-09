//! The card abstraction the preflop solver plays its postflop streets on.
//!
//! Before the flop a player knows its hand class, one of the 169, which loses nothing. After it,
//! a player knows only its *bucket* on the street: a number from 0 that groups hands of like
//! strength, the weakest first. [`CardAbstraction`] gives a hand's bucket on a street, and its
//! two implementations are the M6 bucket files ([`BucketFiles`]) and, for tests that should not
//! need them, the hand's category ([`HandCategories`]).

use std::path::{Path, PathBuf};

use thiserror::Error;

use pk_abstraction::{BucketError, BucketFile};
use pk_core::{CardSet, Category, evaluate};
use pk_game::Street;

/// What a player knows of its hand after the flop.
pub trait CardAbstraction: Sync {
    /// How many buckets `street` has. Buckets are numbered from 0.
    fn buckets(&self, street: Street) -> usize;

    /// The bucket of the hand that holds `hole` on `board`, the street's cards: three on the
    /// flop, four on the turn, five on the river.
    fn bucket(&self, street: Street, hole: CardSet, board: CardSet) -> u16;

    /// A number that differs between abstractions that bucket hands differently, so that a
    /// checkpoint taken on one is not resumed on another.
    fn fingerprint(&self) -> u64;
}

/// Why the bucket files could not be used.
#[derive(Debug, Error)]
pub enum AbstractionError {
    #[error(
        "there is no {street} bucket file at {}; build it with `solver build-buckets --street {street} --out {}`",
        .path.display(), .dir.display()
    )]
    Missing {
        street: Street,
        path: PathBuf,
        dir: PathBuf,
    },
    #[error(transparent)]
    Bucket(#[from] BucketError),
    #[error("{} holds the {found}'s buckets, not the {street}'s", .path.display())]
    WrongStreet {
        street: Street,
        found: String,
        path: PathBuf,
    },
}

/// The three bucket files of M6, `flop.pkb`, `turn.pkb` and `river.pkb` in one folder, mapped
/// into memory.
#[derive(Debug)]
pub struct BucketFiles {
    files: [BucketFile; 3],
}

impl BucketFiles {
    /// Maps the three files in `dir` and checks each header and length. The buckets are not
    /// hashed; see [`BucketFiles::verify`].
    pub fn open(dir: &Path) -> Result<BucketFiles, AbstractionError> {
        let open = |street: Street| -> Result<BucketFile, AbstractionError> {
            let path = dir.join(format!("{street}.pkb"));
            if !path.exists() {
                return Err(AbstractionError::Missing {
                    street,
                    path,
                    dir: dir.to_path_buf(),
                });
            }
            let file = BucketFile::open(&path)?;
            let found = file.header().params.street;
            if found.board_cards() != board_cards(street) {
                return Err(AbstractionError::WrongStreet {
                    street,
                    found: found.name().to_string(),
                    path,
                });
            }
            Ok(file)
        };
        Ok(BucketFiles {
            files: [
                open(Street::Flop)?,
                open(Street::Turn)?,
                open(Street::River)?,
            ],
        })
    }

    /// Hashes each file's buckets and checks them against its header.
    pub fn verify(&self) -> Result<(), AbstractionError> {
        for file in &self.files {
            file.verify()?;
        }
        Ok(())
    }

    /// The file of a street.
    pub fn file(&self, street: Street) -> &BucketFile {
        &self.files[street_index(street)]
    }
}

impl CardAbstraction for BucketFiles {
    fn buckets(&self, street: Street) -> usize {
        self.file(street).header().buckets
    }

    fn bucket(&self, street: Street, hole: CardSet, board: CardSet) -> u16 {
        self.file(street).bucket_of(hole, board)
    }

    fn fingerprint(&self) -> u64 {
        // The three files' hashes, combined in street order by FNV-1a over their bytes.
        let mut hash = FNV_OFFSET;
        for file in &self.files {
            hash = fnv1a(hash, &file.header().hash.to_le_bytes());
        }
        hash
    }
}

/// Buckets by the category of the best five cards, from high card to straight flush, on every
/// street: 9 buckets, with nothing to build or load. For tests only: it ignores draws and
/// kickers, so it is a poor abstraction to solve on.
#[derive(Debug, Clone, Copy, Default)]
pub struct HandCategories;

impl CardAbstraction for HandCategories {
    fn buckets(&self, _street: Street) -> usize {
        Category::ALL.len()
    }

    fn bucket(&self, _street: Street, hole: CardSet, board: CardSet) -> u16 {
        let category = evaluate(union(hole, board)).category();
        Category::ALL
            .iter()
            .position(|&c| c == category)
            .expect("every category is listed") as u16
    }

    fn fingerprint(&self) -> u64 {
        fnv1a(FNV_OFFSET, b"hand categories")
    }
}

/// The index of a street among flop, turn and river.
pub(crate) fn street_index(street: Street) -> usize {
    match street {
        Street::Flop => 0,
        Street::Turn => 1,
        Street::River => 2,
    }
}

/// The board cards a street has dealt.
pub(crate) fn board_cards(street: Street) -> u8 {
    3 + street_index(street) as u8
}

pub(crate) fn union(a: CardSet, b: CardSet) -> CardSet {
    CardSet::from_bits(a.bits() | b.bits())
}

pub(crate) const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// 64-bit FNV-1a, continued from `hash` over `bytes`.
pub(crate) fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use pk_core::Card;

    use super::*;

    fn cards(text: &str) -> CardSet {
        text.as_bytes()
            .chunks(2)
            .map(|pair| std::str::from_utf8(pair).unwrap().parse::<Card>().unwrap())
            .fold(CardSet::EMPTY, |set, card| {
                union(set, CardSet::single(card))
            })
    }

    #[test]
    fn hand_categories_bucket_by_the_best_five_cards() {
        let abstraction = HandCategories;
        assert_eq!(abstraction.buckets(Street::Flop), 9);
        let flop = cards("Ks7d2c");
        assert_eq!(abstraction.bucket(Street::Flop, cards("AhQd"), flop), 0);
        assert_eq!(abstraction.bucket(Street::Flop, cards("AhKd"), flop), 1);
        assert_eq!(abstraction.bucket(Street::Flop, cards("7h7s"), flop), 3);
        let river = cards("Ks7d2c9h3s");
        assert_eq!(abstraction.bucket(Street::River, cards("KdKh"), river), 3);
        assert_eq!(abstraction.bucket(Street::River, cards("8h6h"), river), 0);
        let straight = cards("Ks7d2c9h5s");
        assert_eq!(
            abstraction.bucket(Street::River, cards("8c6s"), straight),
            4
        );
    }

    #[test]
    fn a_missing_bucket_file_says_how_to_build_it() {
        let dir = std::env::temp_dir().join("pk-preflop-no-buckets-here");
        let message = BucketFiles::open(&dir).unwrap_err().to_string();
        assert!(message.contains("flop.pkb"), "{message}");
        assert!(
            message.contains("solver build-buckets --street flop --out"),
            "{message}"
        );
    }
}
