//! k-means under earth mover's distance, on rows of whole numbers.
//!
//! The points are rows of `dims` whole numbers, each with a whole-number weight. For histograms on
//! the same bins written cumulatively, as [`crate::histograms`] keeps them, earth mover's
//! distance is the L1 distance between rows, up to a constant (DECISIONS P11), so this is k-means
//! under the L1 distance: each point goes to its nearest centre, and each centre is the weighted
//! mean of its points (DECISIONS P92). A river hand's equity is a row of one number, its count,
//! and the same code clusters it.
//!
//! # Steps
//!
//! 1. **Seeding**, k-means++: the first centre is a point drawn in proportion to its weight, and
//!    each next one a point drawn in proportion to its weight times the square of its distance to
//!    the nearest centre so far. Seeding stops early if every point already sits on a centre, so
//!    a clustering can have fewer clusters than asked for.
//! 2. **Lloyd's iterations**: assign every point to its nearest centre, the lowest-numbered of
//!    those at the same distance, then move each centre to the weighted mean of its points. A
//!    centre left with no points moves to the point farthest from its own centre, the
//!    lowest-indexed of those as far. Stop when an assignment moves no point, or after the
//!    iterations allowed.
//! 3. Clusters still empty at the end are dropped and the rest renumbered in order.
//!
//! # Determinism
//!
//! Every number is whole. Weighted sums are exact in `u64`, so the order in which threads add
//! them does not matter. Centres are kept in fixed point, the points' unit split into `2^shift`
//! with `shift` as large as keeps every distance within an `i32`, and the mean is rounded to the
//! nearest step. Seeding draws from a [`ChaCha8Rng`] seeded by the caller, over exact running
//! totals in a fixed order. So a clustering is the same on any number of threads and any machine,
//! given the same points and seed. Whole numbers also let the compiler vectorize the distance
//! sums, which it may not do for floating-point sums since that would reorder them.
//!
//! # References
//!
//! - Lloyd, *Least Squares Quantization in PCM*, IEEE Transactions on Information Theory (1982):
//!   the iterations.
//! - Arthur and Vassilvitskii, *k-means++: The Advantages of Careful Seeding*, SODA (2007): the
//!   seeding.
//! - Johanson, Burch, Valenzano and Bowling, *Evaluating State-Space Abstractions in
//!   Extensive-Form Games*, AAMAS (2013): k-means with earth mover's distance on equity
//!   histograms, each centre the mean of its histograms.

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};
use rayon::prelude::*;

use crate::Progress;
use crate::histograms::Count;

/// The points one task assigns at a time.
const CHUNK: usize = 4_096;

/// The most clusters, so that a cluster's number fits in a `u16`.
pub const MAX_CLUSTERS: usize = 1 << 16;

/// What to cluster for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KMeans {
    /// The number of clusters asked for.
    pub clusters: usize,
    /// The most iterations of assigning and moving the centres.
    pub max_iterations: usize,
    /// The seed of the seeding's draws.
    pub seed: u64,
}

/// The result of [`cluster`]: each point's cluster and each cluster's centre.
#[derive(Debug, Clone, PartialEq)]
pub struct Clustering {
    dims: usize,
    assignments: Vec<u16>,
    centroids: Vec<f64>,
    weights: Vec<u64>,
    iterations: usize,
    converged: bool,
    cost: f64,
}

impl Clustering {
    /// The number of clusters, at most the number asked for.
    pub fn clusters(&self) -> usize {
        self.weights.len()
    }

    /// The cluster of each point, in point order.
    pub fn assignments(&self) -> &[u16] {
        &self.assignments
    }

    /// Cluster `cluster`'s centre: the weighted mean of its points, to within the fixed point's
    /// step.
    pub fn centroid(&self, cluster: usize) -> &[f64] {
        &self.centroids[cluster * self.dims..(cluster + 1) * self.dims]
    }

    /// The total weight of each cluster's points.
    pub fn weights(&self) -> &[u64] {
        &self.weights
    }

    /// The iterations run.
    pub fn iterations(&self) -> usize {
        self.iterations
    }

    /// Whether the last iteration moved no point.
    pub fn converged(&self) -> bool {
        self.converged
    }

    /// The weighted mean distance from each point to its cluster's centre, as the last
    /// assignment measured it, in the points' units.
    pub fn cost(&self) -> f64 {
        self.cost
    }

    /// Renumbers the clusters so that cluster `order[i]` becomes cluster `i`.
    ///
    /// # Panics
    ///
    /// If `order` is not a permutation of the clusters.
    pub fn renumber(&mut self, order: &[usize]) {
        let clusters = self.clusters();
        assert_eq!(order.len(), clusters, "one entry for each cluster");
        let mut new_number = vec![usize::MAX; clusters];
        for (new, &old) in order.iter().enumerate() {
            assert!(
                new_number[old] == usize::MAX,
                "cluster {old} is listed twice"
            );
            new_number[old] = new;
        }
        for assignment in &mut self.assignments {
            *assignment = new_number[*assignment as usize] as u16;
        }
        self.centroids = order
            .iter()
            .flat_map(|&old| self.centroids[old * self.dims..(old + 1) * self.dims].to_vec())
            .collect();
        self.weights = order.iter().map(|&old| self.weights[old]).collect();
    }
}

/// Clusters the points: `data` holds one row of `dims` numbers for each point, one after
/// another, and `weights` one weight for each point. The work runs on the current rayon pool,
/// and `progress` hears of each centre seeded and each iteration.
///
/// # Panics
///
/// If there are no points, `data` does not hold `dims` numbers for each weight, the clusters
/// asked for are none or more than [`MAX_CLUSTERS`], no iteration is allowed, every weight is
/// zero, or the rows' numbers are too large for any fixed point to keep a distance within an
/// `i32`.
pub fn cluster<T: Count, W: Copy + Into<u64> + Sync>(
    data: &[T],
    dims: usize,
    weights: &[W],
    params: KMeans,
    progress: &(dyn Fn(Progress) + Sync),
) -> Clustering {
    let points = weights.len();
    assert!(points > 0, "there are points to cluster");
    assert!(
        dims > 0 && data.len() == points * dims,
        "one row for each weight"
    );
    assert!(
        (1..=MAX_CLUSTERS).contains(&params.clusters),
        "1 to {MAX_CLUSTERS} clusters"
    );
    assert!(params.max_iterations > 0, "at least one iteration");
    let largest = data
        .par_iter()
        .map(|&value| value.into())
        .max()
        .unwrap_or(0);
    let shift = fixed_point_shift(dims, largest);

    let mut rng = ChaCha8Rng::seed_from_u64(params.seed);
    let mut centroids = seed(
        data,
        dims,
        weights,
        params.clusters,
        shift,
        &mut rng,
        progress,
    );
    let clusters = centroids.len() / dims;

    let mut assignments = vec![u16::MAX; points];
    let mut distances = vec![0u32; points];
    let mut iterations = 0;
    let mut converged = false;
    let mut cost = 0.0;
    let mut cluster_weights = vec![0u64; clusters];
    for iteration in 1..=params.max_iterations {
        let pass = assign(
            data,
            dims,
            weights,
            &centroids,
            shift,
            &mut assignments,
            &mut distances,
        );
        iterations = iteration;
        cost = pass.cost as f64 / pass.weights.iter().sum::<u64>() as f64 / (1u64 << shift) as f64;
        progress(Progress::Iteration {
            iteration,
            moved: pass.moved,
            cost,
        });
        move_centroids(&mut centroids, dims, &pass, shift);
        cluster_weights = pass.weights;
        if pass.moved == 0 {
            converged = true;
            break;
        }
        let empty: Vec<usize> = (0..clusters).filter(|&c| cluster_weights[c] == 0).collect();
        if !empty.is_empty() && iteration < params.max_iterations {
            reseed_empty(data, dims, shift, &empty, &mut distances, &mut centroids);
        }
    }

    // Drop the clusters that hold no point, keeping the others in order.
    let kept: Vec<usize> = (0..clusters).filter(|&c| cluster_weights[c] > 0).collect();
    let mut new_number = vec![u16::MAX; clusters];
    for (new, &old) in kept.iter().enumerate() {
        new_number[old] = new as u16;
    }
    for assignment in &mut assignments {
        *assignment = new_number[*assignment as usize];
    }
    let step = (1u64 << shift) as f64;
    Clustering {
        dims,
        assignments,
        centroids: kept
            .iter()
            .flat_map(|&c| centroids[c * dims..(c + 1) * dims].iter())
            .map(|&value| f64::from(value) / step)
            .collect(),
        weights: kept.iter().map(|&c| cluster_weights[c]).collect(),
        iterations,
        converged,
        cost,
    }
}

/// The largest `shift` such that `dims` differences of numbers up to `largest`, each in units of
/// `2^-shift`, sum to less than `2^31`.
fn fixed_point_shift(dims: usize, largest: u32) -> u32 {
    let span = dims as u64 * u64::from(largest.max(1));
    let mut shift = 0;
    while (span << (shift + 1)) < 1 << 31 {
        shift += 1;
    }
    assert!(
        span << shift < 1 << 31,
        "rows of {dims} numbers up to {largest} are too large to cluster"
    );
    shift
}

/// Row `point`, in fixed point.
fn scaled_row<T: Count>(data: &[T], dims: usize, point: usize, shift: u32, out: &mut [i32]) {
    for (out, &value) in out.iter_mut().zip(&data[point * dims..(point + 1) * dims]) {
        let value: u32 = value.into();
        *out = (value << shift) as i32;
    }
}

/// The L1 distance between two rows.
fn row_distance<T: Count>(data: &[T], dims: usize, a: usize, b: usize) -> u32 {
    let (a, b) = (
        &data[a * dims..(a + 1) * dims],
        &data[b * dims..(b + 1) * dims],
    );
    a.iter()
        .zip(b)
        .map(|(&x, &y)| {
            let (x, y): (u32, u32) = (x.into(), y.into());
            x.abs_diff(y)
        })
        .sum()
}

/// The nearest of the centres to a fixed-point row, the lowest-numbered of those at the same
/// distance, and the distance.
fn nearest(row: &[i32], centroids: &[i32]) -> (usize, u32) {
    let mut best = (0, u32::MAX);
    for (cluster, centroid) in centroids.chunks_exact(row.len()).enumerate() {
        let distance: u32 = row.iter().zip(centroid).map(|(&p, &c)| p.abs_diff(c)).sum();
        if distance < best.1 {
            best = (cluster, distance);
        }
    }
    best
}

/// k-means++: up to `clusters` points as the first centres, in fixed point.
fn seed<T: Count, W: Copy + Into<u64> + Sync>(
    data: &[T],
    dims: usize,
    weights: &[W],
    clusters: usize,
    shift: u32,
    rng: &mut ChaCha8Rng,
    progress: &(dyn Fn(Progress) + Sync),
) -> Vec<i32> {
    let mut closest = vec![u32::MAX; weights.len()];
    let mut centres =
        vec![draw(rng, weights, &closest, |weight, _| weight).expect("a point has weight")];
    progress(Progress::Seeding {
        centres: 1,
        total: clusters,
    });
    while centres.len() < clusters {
        let newest = *centres.last().expect("a centre is drawn");
        closest
            .par_iter_mut()
            .enumerate()
            .for_each(|(point, closest)| {
                *closest = (*closest).min(row_distance(data, dims, point, newest));
            });
        let Some(next) = draw(rng, weights, &closest, |weight, distance| {
            weight * u128::from(distance) * u128::from(distance)
        }) else {
            break;
        };
        centres.push(next);
        progress(Progress::Seeding {
            centres: centres.len(),
            total: clusters,
        });
    }

    let mut centroids = vec![0; centres.len() * dims];
    for (centroid, &point) in centroids.chunks_exact_mut(dims).zip(&centres) {
        scaled_row(data, dims, point, shift, centroid);
    }
    centroids
}

/// A point drawn in proportion to `mass(weight, closest)`, or none if every mass is zero. The
/// totals are exact and taken in a fixed order of chunks, so the draw depends only on the
/// generator and the masses.
fn draw<W: Copy + Into<u64> + Sync>(
    rng: &mut ChaCha8Rng,
    weights: &[W],
    closest: &[u32],
    mass: impl Fn(u128, u32) -> u128 + Sync,
) -> Option<usize> {
    let mass_of = |point: usize| mass(u128::from(weights[point].into()), closest[point]);
    let totals: Vec<u128> = (0..weights.len().div_ceil(CHUNK))
        .into_par_iter()
        .map(|chunk| {
            (chunk * CHUNK..((chunk + 1) * CHUNK).min(weights.len()))
                .map(mass_of)
                .sum()
        })
        .collect();
    let total: u128 = totals.iter().sum();
    if total == 0 {
        return None;
    }
    let mut target = below(rng, total);
    let chunk = totals
        .iter()
        .position(|&chunk_total| {
            if target < chunk_total {
                true
            } else {
                target -= chunk_total;
                false
            }
        })
        .expect("the target is below the total");
    (chunk * CHUNK..).find(|&point| {
        let point_mass = mass_of(point);
        if target < point_mass {
            true
        } else {
            target -= point_mass;
            false
        }
    })
}

/// A uniform whole number below `bound`, by rejection from 128 random bits.
fn below(rng: &mut ChaCha8Rng, bound: u128) -> u128 {
    let limit = u128::MAX - u128::MAX % bound;
    loop {
        let bits = u128::from(rng.next_u64()) << 64 | u128::from(rng.next_u64());
        if bits < limit {
            return bits % bound;
        }
    }
}

/// What an assignment pass adds up, over the points it saw.
struct Pass {
    /// Each cluster's weighted sum of its points' rows, in the points' units.
    sums: Vec<u64>,
    /// Each cluster's total weight.
    weights: Vec<u64>,
    /// The weighted sum of the distances, in fixed point.
    cost: u128,
    /// The points whose cluster changed.
    moved: u64,
}

impl Pass {
    fn new(clusters: usize, dims: usize) -> Pass {
        Pass {
            sums: vec![0; clusters * dims],
            weights: vec![0; clusters],
            cost: 0,
            moved: 0,
        }
    }

    fn merge(mut self, other: Pass) -> Pass {
        for (sum, other) in self.sums.iter_mut().zip(&other.sums) {
            *sum += other;
        }
        for (weight, other) in self.weights.iter_mut().zip(&other.weights) {
            *weight += other;
        }
        self.cost += other.cost;
        self.moved += other.moved;
        self
    }
}

/// Assigns every point to its nearest centre, recording its distance, and adds up the pass.
fn assign<T: Count, W: Copy + Into<u64> + Sync>(
    data: &[T],
    dims: usize,
    weights: &[W],
    centroids: &[i32],
    shift: u32,
    assignments: &mut [u16],
    distances: &mut [u32],
) -> Pass {
    let clusters = centroids.len() / dims;
    assignments
        .par_chunks_mut(CHUNK)
        .zip(distances.par_chunks_mut(CHUNK))
        .enumerate()
        .fold(
            || Pass::new(clusters, dims),
            |mut pass, (chunk, (assignments, distances))| {
                let mut row = vec![0i32; dims];
                for (offset, (assignment, distance)) in
                    assignments.iter_mut().zip(distances.iter_mut()).enumerate()
                {
                    let point = chunk * CHUNK + offset;
                    scaled_row(data, dims, point, shift, &mut row);
                    let (cluster, to_centre) = nearest(&row, centroids);
                    if *assignment != cluster as u16 {
                        *assignment = cluster as u16;
                        pass.moved += 1;
                    }
                    *distance = to_centre;
                    let weight: u64 = weights[point].into();
                    pass.weights[cluster] += weight;
                    pass.cost += u128::from(weight) * u128::from(to_centre);
                    let sums = &mut pass.sums[cluster * dims..(cluster + 1) * dims];
                    for (sum, &value) in
                        sums.iter_mut().zip(&data[point * dims..(point + 1) * dims])
                    {
                        let value: u32 = value.into();
                        *sum += weight * u64::from(value);
                    }
                }
                pass
            },
        )
        .reduce(|| Pass::new(clusters, dims), Pass::merge)
}

/// Moves each centre that has points to their weighted mean, rounded to the nearest step of the
/// fixed point.
fn move_centroids(centroids: &mut [i32], dims: usize, pass: &Pass, shift: u32) {
    for (cluster, centroid) in centroids.chunks_exact_mut(dims).enumerate() {
        let weight = u128::from(pass.weights[cluster]);
        if weight == 0 {
            continue;
        }
        for (value, &sum) in centroid
            .iter_mut()
            .zip(&pass.sums[cluster * dims..(cluster + 1) * dims])
        {
            *value = (((u128::from(sum) << shift) + weight / 2) / weight) as i32;
        }
    }
}

/// Moves each empty cluster's centre to the point farthest from its own centre, the
/// lowest-indexed of those as far, a different point for each. Clusters stay empty when every
/// point sits on its centre.
fn reseed_empty<T: Count>(
    data: &[T],
    dims: usize,
    shift: u32,
    empty: &[usize],
    distances: &mut [u32],
    centroids: &mut [i32],
) {
    for &cluster in empty {
        let (farthest, distance) = distances
            .par_iter()
            .enumerate()
            .map(|(point, &distance)| (point, distance))
            .reduce(
                || (usize::MAX, 0),
                |a, b| {
                    if b.1 > a.1 || (b.1 == a.1 && b.0 < a.0) {
                        b
                    } else {
                        a
                    }
                },
            );
        if distance == 0 {
            return;
        }
        scaled_row(
            data,
            dims,
            farthest,
            shift,
            &mut centroids[cluster * dims..(cluster + 1) * dims],
        );
        distances[farthest] = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(clusters: usize, seed: u64) -> KMeans {
        KMeans {
            clusters,
            max_iterations: 100,
            seed,
        }
    }

    /// Clusters on a pool of `threads` threads.
    fn cluster_on<T: Count, W: Copy + Into<u64> + Sync>(
        threads: usize,
        data: &[T],
        dims: usize,
        weights: &[W],
        params: KMeans,
    ) -> Clustering {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| cluster(data, dims, weights, params, &|_| {}))
    }

    /// The cumulative row of a histogram.
    fn cumulative(histogram: &[u16]) -> Vec<u16> {
        histogram
            .iter()
            .scan(0, |total, &count| {
                *total += count;
                Some(*total)
            })
            .collect()
    }

    /// Earth mover's distance between two histograms of the same mass, by moving unit masses:
    /// in one dimension, pairing the units of the two in sorted order is optimal.
    fn transport(a: &[u16], b: &[u16]) -> u32 {
        let units = |h: &[u16]| -> Vec<u32> {
            h.iter()
                .enumerate()
                .flat_map(|(bin, &count)| std::iter::repeat_n(bin as u32, count as usize))
                .collect()
        };
        units(a)
            .iter()
            .zip(units(b))
            .map(|(&x, y)| x.abs_diff(y))
            .sum()
    }

    /// A pseudo-random generator for test data.
    fn numbers(seed: u64) -> impl FnMut(u64) -> u64 {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        move |bound| rng.next_u64() % bound
    }

    #[test]
    fn earth_movers_distance_is_the_l1_distance_between_cumulative_rows() {
        let mut next = numbers(11);
        for _ in 0..200 {
            let bins = 2 + next(8) as usize;
            let mass = 1 + next(30) as u16;
            let random = |next: &mut dyn FnMut(u64) -> u64| {
                let mut h = vec![0u16; bins];
                for _ in 0..mass {
                    h[next(bins as u64) as usize] += 1;
                }
                h
            };
            let (a, b) = (random(&mut next), random(&mut next));
            let rows: Vec<u16> = cumulative(&a).into_iter().chain(cumulative(&b)).collect();
            assert_eq!(row_distance(&rows, bins, 0, 1), transport(&a, &b));
        }
    }

    #[test]
    fn the_fixed_point_keeps_every_distance_within_an_i32() {
        assert_eq!(fixed_point_shift(50, 46), 19);
        assert_eq!(fixed_point_shift(50, 1_081), 15);
        assert_eq!(fixed_point_shift(1, 1_980), 20);
        for (dims, largest) in [(50, 46), (50, 1_081), (1, 1_980), (3, 1)] {
            let shift = fixed_point_shift(dims, largest);
            assert!((dims as u64 * u64::from(largest)) << shift < 1 << 31);
            assert!((dims as u64 * u64::from(largest)) << (shift + 1) >= 1 << 31);
        }
    }

    #[test]
    fn separated_groups_are_found() {
        // Three groups of cumulative rows, each a centre with a little noise.
        let centres: [[u16; 4]; 3] = [[10, 20, 30, 40], [0, 0, 5, 40], [30, 38, 40, 40]];
        let mut next = numbers(3);
        let mut data = Vec::new();
        let mut group = Vec::new();
        for _ in 0..300 {
            let g = next(3) as usize;
            group.push(g);
            data.extend(centres[g].iter().map(|&v| v + next(2) as u16));
        }
        let weights = vec![1u8; group.len()];
        let clustering = cluster_on(4, &data, 4, &weights, params(3, 7));
        assert!(clustering.converged());
        assert_eq!(clustering.clusters(), 3);
        for g in 0..3 {
            let mut clusters: Vec<u16> = (0..group.len())
                .filter(|&p| group[p] == g)
                .map(|p| clustering.assignments()[p])
                .collect();
            clusters.dedup();
            assert_eq!(clusters.len(), 1, "group {g} is split");
        }
    }

    #[test]
    fn the_result_is_the_same_on_any_number_of_threads() {
        let mut next = numbers(5);
        let data: Vec<u8> = (0..20_000 * 5).map(|_| next(47) as u8).collect();
        let weights: Vec<u8> = (0..20_000).map(|_| 1 + next(24) as u8).collect();
        let one = cluster_on(1, &data, 5, &weights, params(40, 99));
        for threads in [2, 3, 8] {
            assert_eq!(cluster_on(threads, &data, 5, &weights, params(40, 99)), one);
        }
        assert_eq!(one.clusters(), 40);
        let other_seed = cluster_on(4, &data, 5, &weights, params(40, 100));
        assert_ne!(other_seed.assignments(), one.assignments());
    }

    #[test]
    fn weights_pull_the_centre() {
        let data: [u16; 2] = [0, 10];
        let clustering = cluster_on(2, &data, 1, &[3u64, 1], params(1, 0));
        assert_eq!(clustering.centroid(0), &[2.5]);
        assert_eq!(clustering.weights(), &[4]);
        assert_eq!(clustering.cost(), (3.0 * 2.5 + 7.5) / 4.0);
    }

    #[test]
    fn one_dimension_gives_intervals() {
        // Every count from 0 to 1,980, as a river's values, with uneven weights.
        let data: Vec<u16> = (0..=1_980).collect();
        let weights: Vec<u64> = (0..=1_980u64).map(|v| 1 + (v * 7919) % 13).collect();
        let mut clustering = cluster_on(4, &data, 1, &weights, params(12, 3));
        assert_eq!(clustering.clusters(), 12);
        let mut order: Vec<usize> = (0..12).collect();
        order.sort_by(|&a, &b| clustering.centroid(a)[0].total_cmp(&clustering.centroid(b)[0]));
        clustering.renumber(&order);
        // Renumbered by centre, the clusters run in order along the line.
        assert!(clustering.assignments().windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(clustering.assignments()[0], 0);
        assert_eq!(clustering.assignments()[1_980], 11);
    }

    #[test]
    fn fewer_distinct_points_than_clusters_give_fewer_clusters() {
        let data: Vec<u16> = [5, 5, 9, 9, 9, 30].to_vec();
        let clustering = cluster_on(2, &data, 1, &[1u8; 6], params(10, 1));
        assert_eq!(clustering.clusters(), 3);
        assert_eq!(clustering.cost(), 0.0);
        assert!(clustering.converged());
    }

    #[test]
    fn an_empty_cluster_takes_the_farthest_point() {
        let data: Vec<u16> = vec![0, 1, 2, 50, 3];
        let mut distances = vec![0, 1, 2, 50, 3];
        let mut centroids = vec![0i32, 7 << 4];
        reseed_empty(&data, 1, 4, &[1], &mut distances, &mut centroids);
        assert_eq!(centroids, vec![0, 50 << 4]);
        assert_eq!(distances[3], 0);
    }

    #[test]
    fn renumbering_moves_assignments_centres_and_weights_together() {
        let data: Vec<u16> = vec![0, 100, 200];
        let mut clustering = cluster_on(1, &data, 1, &[1u8, 2, 3], params(3, 4));
        let before = clustering.clone();
        let order = [2, 0, 1];
        clustering.renumber(&order);
        for point in 0..3 {
            let old = before.assignments()[point] as usize;
            let new = clustering.assignments()[point] as usize;
            assert_eq!(order[new], old);
            assert_eq!(clustering.centroid(new), before.centroid(old));
            assert_eq!(clustering.weights()[new], before.weights()[old]);
        }
    }

    #[test]
    fn draws_are_uniform_below_the_bound() {
        let mut rng = ChaCha8Rng::seed_from_u64(8);
        let mut seen = [0u32; 6];
        for _ in 0..6_000 {
            seen[below(&mut rng, 6) as usize] += 1;
        }
        assert!(
            seen.iter().all(|&count| (900..1_100).contains(&count)),
            "{seen:?}"
        );
    }
}
