//! Bucket tables: each hand's bucket on a street, built once and kept in a file.
//!
//! [`build`] runs the whole pipeline for one street: the river equity table, then on the flop and
//! the turn the histograms clustered by k-means, and on the river the equity counts clustered by
//! k-means in one dimension. Buckets are numbered by their centre's mean equity, the weakest 0
//! (DECISIONS P94), so that buckets next to each other in number hold hands of near strength.
//!
//! # The file
//!
//! One file a street (DECISIONS P95): a header of [`HEADER_BYTES`], then one little-endian `u16`
//! bucket for each index under [`HandIndexer::hold_em`], in index order. The header holds, each
//! little-endian:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 0–7 | the magic `PKBUCKET` |
//! | 8–11 | the format version, [`FORMAT_VERSION`] |
//! | 12–15 | the board's cards: 3 for the flop, 4 for the turn, 5 for the river |
//! | 16–19 | the buckets asked for |
//! | 20–23 | the buckets made, which can be fewer |
//! | 24–27 | the histograms' bins, 0 on the river |
//! | 28–31 | the most iterations of k-means allowed |
//! | 32–35 | the iterations run |
//! | 36–39 | 1 if the last iteration moved no hand, else 0 |
//! | 40–47 | the seed |
//! | 48–55 | the number of hands, one for each index |
//! | 56–63 | the mean earth mover's distance from a hand to its bucket's centre, in equity, as an `f64` |
//! | 64–71 | the 64-bit FNV-1a hash of the buckets' bytes |
//!
//! A file is written to a temporary name and renamed, so a file under the street's name is always
//! whole. [`BucketFile`] maps one into memory and reads buckets from it.

use std::fmt;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use memmap2::Mmap;
use pk_core::{CardSet, HandIndexer};
use rayon::prelude::*;
use thiserror::Error;

use crate::Progress;
use crate::histograms::{Count, DEFAULT_BINS, Histograms};
use crate::kmeans::{Clustering, KMeans, cluster};
use crate::river::{EQUITY_SCALE, RiverEquity};

/// The first bytes of every bucket file.
pub const MAGIC: [u8; 8] = *b"PKBUCKET";

/// The version of the file format this code reads and writes.
pub const FORMAT_VERSION: u32 = 1;

/// The bytes of a file's header, before the buckets.
pub const HEADER_BYTES: usize = 72;

/// The buckets a street has unless a build asks for others.
pub const DEFAULT_BUCKETS: usize = 200;

/// The most iterations of k-means unless a build asks for others.
pub const DEFAULT_ITERATIONS: usize = 100;

/// The seed of k-means++ unless a build asks for another.
pub const DEFAULT_SEED: u64 = 1;

/// A street the abstraction buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Street {
    Flop,
    Turn,
    River,
}

impl Street {
    pub const ALL: [Street; 3] = [Street::Flop, Street::Turn, Street::River];

    /// The cards on the street's board.
    pub fn board_cards(self) -> u8 {
        match self {
            Street::Flop => 3,
            Street::Turn => 4,
            Street::River => 5,
        }
    }

    /// The street whose board holds `cards` cards.
    pub fn with_board_cards(cards: u8) -> Option<Street> {
        Street::ALL
            .into_iter()
            .find(|street| street.board_cards() == cards)
    }

    /// The street's indexer: the hole cards and the board as two rounds.
    pub fn indexer(self) -> HandIndexer {
        HandIndexer::hold_em(self.board_cards())
    }

    /// The street's name in lower case, which is also its file's name.
    pub fn name(self) -> &'static str {
        match self {
            Street::Flop => "flop",
            Street::Turn => "turn",
            Street::River => "river",
        }
    }
}

impl fmt::Display for Street {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// What a street's buckets are built with. Two builds with the same parameters give the same
/// buckets, byte for byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BucketParams {
    pub street: Street,
    /// The buckets asked for.
    pub buckets: usize,
    /// The bins of each hand's equity histogram on the flop and the turn; 0 on the river, which
    /// has none.
    pub bins: usize,
    /// The most iterations of k-means.
    pub max_iterations: usize,
    /// The seed of k-means++'s draws.
    pub seed: u64,
}

impl BucketParams {
    /// The defaults for `street`: 200 buckets, 50 bins, 100 iterations and seed 1.
    pub fn new(street: Street) -> BucketParams {
        BucketParams {
            street,
            buckets: DEFAULT_BUCKETS,
            bins: DEFAULT_BINS,
            max_iterations: DEFAULT_ITERATIONS,
            seed: DEFAULT_SEED,
        }
        .normalized()
    }

    /// The same parameters, with the bins 0 on the river, where they play no part.
    pub fn normalized(self) -> BucketParams {
        BucketParams {
            bins: if self.street == Street::River {
                0
            } else {
                self.bins
            },
            ..self
        }
    }
}

/// What a bucket file's header holds: what the buckets were built with, how the clustering went,
/// and the buckets' hash.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    pub params: BucketParams,
    /// The buckets made, which can be fewer than asked for.
    pub buckets: usize,
    /// The iterations of k-means run.
    pub iterations: usize,
    /// Whether the last iteration moved no hand.
    pub converged: bool,
    /// The mean earth mover's distance from a hand, as dealt, to its bucket's centre, in equity.
    pub mean_distance: f64,
    /// The number of hands, one for each index.
    pub hands: u64,
    /// The 64-bit FNV-1a hash of the buckets' little-endian bytes.
    pub hash: u64,
}

impl Header {
    fn to_bytes(self) -> [u8; HEADER_BYTES] {
        let mut bytes = [0; HEADER_BYTES];
        let params = self.params;
        bytes[0..8].copy_from_slice(&MAGIC);
        bytes[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        let words = [
            u32::from(params.street.board_cards()),
            params.buckets as u32,
            self.buckets as u32,
            params.bins as u32,
            params.max_iterations as u32,
            self.iterations as u32,
            u32::from(self.converged),
        ];
        for (at, word) in (12..).step_by(4).zip(words) {
            bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        let longs = [
            params.seed,
            self.hands,
            self.mean_distance.to_bits(),
            self.hash,
        ];
        for (at, long) in (40..).step_by(8).zip(longs) {
            bytes[at..at + 8].copy_from_slice(&long.to_le_bytes());
        }
        bytes
    }

    fn from_bytes(bytes: &[u8], path: &Path) -> Result<Header, BucketError> {
        if bytes.len() < HEADER_BYTES || bytes[0..8] != MAGIC {
            return Err(BucketError::NotBucketFile(path.to_path_buf()));
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
        let long = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"));
        let version = word(8);
        if version != FORMAT_VERSION {
            return Err(BucketError::Version {
                path: path.to_path_buf(),
                found: version,
            });
        }
        let street = u8::try_from(word(12))
            .ok()
            .and_then(Street::with_board_cards)
            .ok_or_else(|| BucketError::NotBucketFile(path.to_path_buf()))?;
        Ok(Header {
            params: BucketParams {
                street,
                buckets: word(16) as usize,
                bins: word(24) as usize,
                max_iterations: word(28) as usize,
                seed: long(40),
            },
            buckets: word(20) as usize,
            iterations: word(32) as usize,
            converged: word(36) != 0,
            mean_distance: f64::from_bits(long(56)),
            hands: long(48),
            hash: long(64),
        })
    }
}

/// Why a bucket file could not be read or written.
#[derive(Debug, Error)]
pub enum BucketError {
    #[error("could not read or write `{path}`: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("`{0}` is not a bucket file")]
    NotBucketFile(PathBuf),
    #[error(
        "`{path}` is a bucket file of format version {found}, and this solver reads version \
         {FORMAT_VERSION}; build it again"
    )]
    Version { path: PathBuf, found: u32 },
    #[error(
        "`{path}` holds {found} bytes where its header says {expected}; it is cut short or \
         damaged; build it again"
    )]
    Length {
        path: PathBuf,
        found: u64,
        expected: u64,
    },
    #[error("`{path}` has {found} hands where the {street} has {expected}; build it again")]
    Hands {
        path: PathBuf,
        street: Street,
        found: u64,
        expected: u64,
    },
    #[error("`{0}`'s buckets do not match the hash in its header; it is damaged; build it again")]
    Hash(PathBuf),
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> BucketError + '_ {
    move |source| BucketError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// A street's buckets, built and in memory.
#[derive(Debug, Clone, PartialEq)]
pub struct BucketTable {
    header: Header,
    buckets: Vec<u16>,
}

/// Builds a street's buckets on the current rayon pool. Every step is in whole numbers, so the
/// buckets are the same on any number of threads. `progress` hears of each step as it goes.
///
/// # Panics
///
/// If the parameters ask for no buckets or more than k-means makes, no iteration, or fewer than
/// two bins on the flop or the turn.
pub fn build(params: &BucketParams, progress: &(dyn Fn(Progress) + Sync)) -> BucketTable {
    let params = params.normalized();
    let kmeans = KMeans {
        clusters: params.buckets,
        max_iterations: params.max_iterations,
        seed: params.seed,
    };
    let river = RiverEquity::build(progress);
    let (buckets, clustering, scale) = match params.street {
        Street::River => {
            // Each count from 0 to 1,980 is a point of one number, weighing the hands as dealt
            // that have it.
            let counts: Vec<u16> = (0..=EQUITY_SCALE).collect();
            let mut clustering = cluster(&counts, 1, river.dealt(), kmeans, progress);
            let order = by_strength(&clustering, |centre| centre[0]);
            clustering.renumber(&order);
            let of_count = clustering.assignments();
            let buckets = river
                .counts()
                .par_iter()
                .map(|&count| of_count[usize::from(count)])
                .collect();
            (buckets, clustering, f64::from(EQUITY_SCALE))
        }
        Street::Flop => {
            let histograms = Histograms::flop(&river, params.bins, progress);
            drop(river);
            cluster_histograms(&histograms, kmeans, progress)
        }
        Street::Turn => {
            let histograms = Histograms::turn(&river, params.bins, progress);
            drop(river);
            cluster_histograms(&histograms, kmeans, progress)
        }
    };
    let header = Header {
        params,
        buckets: clustering.clusters(),
        iterations: clustering.iterations(),
        converged: clustering.converged(),
        mean_distance: clustering.cost() / scale,
        hands: buckets.len() as u64,
        hash: hash(&buckets),
    };
    BucketTable { header, buckets }
}

/// Clusters a street's histograms, numbered by strength, and the scale that turns a distance
/// between rows into earth mover's distance in equity: the runouts times the bins.
fn cluster_histograms<T: Count>(
    histograms: &Histograms<T>,
    kmeans: KMeans,
    progress: &(dyn Fn(Progress) + Sync),
) -> (Vec<u16>, Clustering, f64) {
    let mut clustering = cluster(
        histograms.rows(),
        histograms.bins(),
        histograms.class_sizes(),
        kmeans,
        progress,
    );
    let runouts = histograms.runouts();
    let order = by_strength(&clustering, |centre| mean_equity(centre, runouts));
    clustering.renumber(&order);
    let scale = f64::from(runouts) * histograms.bins() as f64;
    (clustering.assignments().to_vec(), clustering, scale)
}

/// The clusters in order of `strength` of their centres, the weakest first, and on a tie the
/// lower-numbered first.
fn by_strength(clustering: &Clustering, strength: impl Fn(&[f64]) -> f64) -> Vec<usize> {
    let strengths: Vec<f64> = (0..clustering.clusters())
        .map(|c| strength(clustering.centroid(c)))
        .collect();
    let mut order: Vec<usize> = (0..clustering.clusters()).collect();
    order.sort_by(|&a, &b| strengths[a].total_cmp(&strengths[b]).then(a.cmp(&b)));
    order
}

/// The mean equity of a cumulative histogram of `runouts`, each bin's runouts at its middle.
///
/// With `c_b` the runouts in bins 0 to `b` of `n` bins, the mean of the middles `(b + ½) / n` is
/// `((n − ½) × runouts − Σ_{b < n−1} c_b) / (n × runouts)`, summing by parts.
pub fn mean_equity(cumulative: &[f64], runouts: u32) -> f64 {
    let bins = cumulative.len() as f64;
    let runouts = f64::from(runouts);
    let below: f64 = cumulative[..cumulative.len() - 1].iter().sum();
    ((bins - 0.5) * runouts - below) / (bins * runouts)
}

impl BucketTable {
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The bucket of the hands of index `index`.
    pub fn bucket(&self, index: u64) -> u16 {
        self.buckets[index as usize]
    }

    /// Every bucket, in index order.
    pub fn buckets(&self) -> &[u16] {
        &self.buckets
    }

    /// Writes the table to `path`, by way of a temporary file beside it renamed into place, and
    /// returns the bytes written.
    pub fn save(&self, path: &Path) -> Result<u64, BucketError> {
        let mut temporary = path.as_os_str().to_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        let file = File::create(&temporary).map_err(io_error(&temporary))?;
        let mut writer = BufWriter::new(file);
        writer
            .write_all(&self.header.to_bytes())
            .map_err(io_error(&temporary))?;
        for chunk in self.buckets.chunks(1 << 16) {
            let bytes: Vec<u8> = chunk.iter().flat_map(|b| b.to_le_bytes()).collect();
            writer.write_all(&bytes).map_err(io_error(&temporary))?;
        }
        let file = writer
            .into_inner()
            .map_err(|error| io_error(&temporary)(error.into_error()))?;
        file.sync_all().map_err(io_error(&temporary))?;
        drop(file);
        fs::rename(&temporary, path).map_err(io_error(path))?;
        Ok((HEADER_BYTES + 2 * self.buckets.len()) as u64)
    }
}

/// A bucket file mapped into memory.
#[derive(Debug)]
pub struct BucketFile {
    path: PathBuf,
    header: Header,
    indexer: HandIndexer,
    map: Mmap,
}

impl BucketFile {
    /// Maps the file at `path` and reads its header, checking that it is a bucket file of this
    /// format whose length matches its street. The buckets are not hashed; see
    /// [`verify`](BucketFile::verify).
    pub fn open(path: &Path) -> Result<BucketFile, BucketError> {
        let file = File::open(path).map_err(io_error(path))?;
        // SAFETY: the map is read-only, and nothing writes a bucket file in place: a build writes
        // a temporary file and renames it over the old one, which leaves an existing map of the
        // old file as it was.
        let map = unsafe { Mmap::map(&file) }.map_err(io_error(path))?;
        let header = Header::from_bytes(&map, path)?;
        let street = header.params.street;
        let indexer = street.indexer();
        let expected = indexer.size(1);
        if header.hands != expected {
            return Err(BucketError::Hands {
                path: path.to_path_buf(),
                street,
                found: header.hands,
                expected,
            });
        }
        let length = (HEADER_BYTES as u64) + 2 * header.hands;
        if map.len() as u64 != length {
            return Err(BucketError::Length {
                path: path.to_path_buf(),
                found: map.len() as u64,
                expected: length,
            });
        }
        Ok(BucketFile {
            path: path.to_path_buf(),
            header,
            indexer,
            map,
        })
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Hashes the buckets and checks the hash against the header's.
    pub fn verify(&self) -> Result<(), BucketError> {
        if hash_bytes(&self.map[HEADER_BYTES..]) == self.header.hash {
            Ok(())
        } else {
            Err(BucketError::Hash(self.path.clone()))
        }
    }

    /// The bucket of the hands of index `index`.
    ///
    /// # Panics
    ///
    /// If the index is not below the number of hands.
    pub fn bucket(&self, index: u64) -> u16 {
        assert!(
            index < self.header.hands,
            "index {index} is past the last hand"
        );
        let at = HEADER_BYTES + 2 * index as usize;
        u16::from_le_bytes([self.map[at], self.map[at + 1]])
    }

    /// The bucket of the hand that holds `hole` on `board`.
    ///
    /// # Panics
    ///
    /// If `hole` is not two cards, the board is not the street's, or they share a card.
    pub fn bucket_of(&self, hole: CardSet, board: CardSet) -> u16 {
        self.bucket(self.indexer.index(&[hole, board]))
    }
}

/// The 64-bit FNV-1a hash of the buckets' little-endian bytes.
pub fn hash(buckets: &[u16]) -> u64 {
    let mut hash = FNV_OFFSET;
    for bucket in buckets {
        for byte in bucket.to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
        }
    }
    hash
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    bytes.iter().fold(FNV_OFFSET, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
    })
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("pk-abstraction-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder.join(name)
    }

    /// A flop table of made-up buckets, as a build would leave it.
    fn flop_table() -> BucketTable {
        let hands = Street::Flop.indexer().size(1);
        let buckets: Vec<u16> = (0..hands).map(|i| (i * 7 % 200) as u16).collect();
        let header = Header {
            params: BucketParams::new(Street::Flop),
            buckets: 200,
            iterations: 37,
            converged: false,
            mean_distance: 0.0183,
            hands,
            hash: hash(&buckets),
        };
        BucketTable { header, buckets }
    }

    #[test]
    fn the_hash_is_fnv_1a_of_the_bytes() {
        // FNV-1a of no bytes is its offset basis, and of "a" a published value.
        assert_eq!(hash_bytes(&[]), FNV_OFFSET);
        assert_eq!(hash_bytes(b"a"), 0xaf63_dc4c_8601_ec8c);
        let buckets = [1u16, 0x0203, 65_535];
        assert_eq!(hash(&buckets), hash_bytes(&[1, 0, 3, 2, 255, 255]));
    }

    #[test]
    fn a_header_reads_back_as_it_was_written() {
        let header = flop_table().header;
        let bytes = header.to_bytes();
        assert_eq!(&bytes[0..8], b"PKBUCKET");
        assert_eq!(Header::from_bytes(&bytes, Path::new("x")).unwrap(), header);
    }

    #[test]
    fn a_saved_table_opens_with_the_same_header_and_buckets() {
        let table = flop_table();
        let path = scratch("flop.pkb");
        let written = table.save(&path).unwrap();
        assert_eq!(written, fs::metadata(&path).unwrap().len());
        let file = BucketFile::open(&path).unwrap();
        assert_eq!(file.header(), table.header());
        file.verify().unwrap();
        for index in (0..table.header().hands).step_by(9_973) {
            assert_eq!(file.bucket(index), table.bucket(index));
        }
        let hole: CardSet = "AhKh".parse().unwrap();
        let board: CardSet = "Ks7d2c".parse().unwrap();
        let index = Street::Flop.indexer().index(&[hole, board]);
        assert_eq!(file.bucket_of(hole, board), table.bucket(index));
        drop(file);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_damaged_file_is_refused() {
        let table = flop_table();
        let path = scratch("damaged.pkb");
        table.save(&path).unwrap();
        let mut bytes = fs::read(&path).unwrap();

        // A flipped bucket fails the hash.
        bytes[HEADER_BYTES + 10] ^= 1;
        fs::write(&path, &bytes).unwrap();
        let file = BucketFile::open(&path).unwrap();
        assert!(matches!(file.verify(), Err(BucketError::Hash(_))));
        drop(file);

        // A file cut short is refused on opening.
        fs::write(&path, &bytes[..bytes.len() - 2]).unwrap();
        assert!(matches!(
            BucketFile::open(&path),
            Err(BucketError::Length { .. })
        ));

        // Another format version, or not a bucket file at all.
        bytes[8] = 9;
        fs::write(&path, &bytes).unwrap();
        assert!(matches!(
            BucketFile::open(&path),
            Err(BucketError::Version { found: 9, .. })
        ));
        fs::write(
            &path,
            b"not a bucket file at all, and long enough to hold a header of 72 bytes",
        )
        .unwrap();
        assert!(matches!(
            BucketFile::open(&path),
            Err(BucketError::NotBucketFile(_))
        ));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_mean_equity_of_a_cumulative_histogram_is_that_of_its_bins_middles() {
        // All in the first bin of 4: the middle of [0, ¼). All in the last: of [¾, 1].
        assert_eq!(mean_equity(&[10.0, 10.0, 10.0, 10.0], 10), 0.125);
        assert_eq!(mean_equity(&[0.0, 0.0, 0.0, 10.0], 10), 0.875);
        // Half in bin 1 and half in bin 2: a half.
        assert_eq!(mean_equity(&[0.0, 5.0, 10.0, 10.0], 10), 0.5);
    }

    #[test]
    fn river_parameters_ignore_the_bins() {
        let mut params = BucketParams::new(Street::River);
        assert_eq!(params.bins, 0);
        params.bins = 30;
        assert_eq!(params.normalized(), BucketParams::new(Street::River));
        assert_eq!(BucketParams::new(Street::Turn).bins, DEFAULT_BINS);
    }

    /// The river's whole build, twice on different numbers of threads: the same buckets, ordered
    /// by strength.
    #[test]
    #[ignore = "slow"]
    fn the_river_builds_the_same_on_any_number_of_threads_in_order_of_strength() {
        let params = BucketParams::new(Street::River);
        let on = |threads| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap()
                .install(|| build(&params, &|_| {}))
        };
        let table = on(16);
        assert_eq!(on(3), table);
        assert_eq!(table.header().buckets, DEFAULT_BUCKETS);

        // Higher equity never has a lower bucket.
        let river = RiverEquity::build(&|_| {});
        let mut bucket_of_count = vec![None; usize::from(EQUITY_SCALE) + 1];
        for (index, &count) in river.counts().iter().enumerate() {
            let bucket = table.bucket(index as u64);
            let seen = bucket_of_count[usize::from(count)].get_or_insert(bucket);
            assert_eq!(*seen, bucket);
        }
        let buckets: Vec<u16> = bucket_of_count.into_iter().flatten().collect();
        assert!(buckets.windows(2).all(|w| w[0] <= w[1]));
    }
}
