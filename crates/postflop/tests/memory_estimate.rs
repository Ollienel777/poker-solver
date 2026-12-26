//! The memory estimate against what a solve allocates, measured by a counting allocator.
//!
//! The allocator counts the bytes the program asks for, as `MemoryEstimate::heap_bytes` does,
//! and keeps the most held at once. Each test solves spots one at a time, holding a lock so that
//! no other test of this file allocates meanwhile, and compares the most the solve held with the
//! estimate: the most held at once of the blocks the solve's threads took while it ran, the
//! thread that calls it and the threads that took their first block meanwhile, its pool's.
//!
//! Blocks taken before the solve, or by other threads, are left out of that count, and so is
//! their giving back. A pool's threads go on after the pool is dropped, giving back what they
//! held, and what crossbeam's epochs keep of an ended thread is given back by whichever thread
//! next collects it, so an earlier pool, a solve's or a test's, gives back memory while the next
//! solve runs. Counted in the whole process, that made the same solve of `turn_small` on 2
//! threads measure anywhere from 735,972 to 876,596 bytes, by what had run before it (#106).
//!
//! The estimate must never be below the measured peak, since its job is to refuse a solve that
//! would not fit, and must be within 5% above it, so that it does not refuse solves that would.
//!
//! Those are the bounds on one thread, where the solve holds the same at every run. On several
//! threads the solve holds its pool's own memory, which depends on how the pool's threads have
//! shared out the jobs, and the estimate counts the growth of every child's vector of frames as
//! if it came at the peak. So the estimate must still never be below the measured peak, and is
//! held to 5% above it plus 16 KiB a thread and 64 KiB.
//!
//! The save's estimate (`estimate_save_memory`) is checked the same way: a spot is solved and
//! saved, and the most held while it saved of what was taken from the solve on, the solution
//! included, is compared with the estimate's heap. It must never be below, and is held to 25%
//! above, since it counts each compressed section as the room zstd's bound gives it, which the
//! numbers decide how much of is used. zstd allocates through Rust's allocator, as `pk-postflop`
//! builds it, so the allocator counts zstd's working memory too.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::mem::size_of;
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

use pk_cfr::{CompressedStorage, Dcfr, Schedule, VectorCfr};
use pk_game::Street;
use pk_postflop::memory::POOL_THREAD_BYTES;
use pk_postflop::{
    MemoryEstimate, PostflopGame, SaveOptions, SolveOptions, Spot, estimate_memory,
    estimate_save_memory, solve,
};
use rayon::ThreadPoolBuilder;

/// The system allocator, counting the bytes held and the most held since the last reset, by
/// the whole process and in the measurement under way (see [`start_measuring`]).
///
/// Each block carries, in the bytes before it, the measurement it was counted in, so that
/// giving it back takes it off that measurement's count only.
struct Counting;

static HELD: AtomicU64 = AtomicU64::new(0);
static MOST: AtomicU64 = AtomicU64::new(0);
/// The blocks asked for so far, by every thread.
static TAKEN: AtomicU64 = AtomicU64::new(0);

/// The measurement under way and the bytes held in the blocks counted in it, as
/// `measurement << MEASUREMENT_SHIFT | bytes`, so that a measurement starts from nothing in one
/// store and a block is counted in it only while it is under way. Measurement 1 is the time
/// before the first; 0 is the measurement of a block counted in none.
static MEASURED: AtomicU64 = AtomicU64::new(1 << MEASUREMENT_SHIFT);
/// The most `MEASURED` has been, packed the same way, so that a later measurement's is always
/// the larger.
static MOST_MEASURED: AtomicU64 = AtomicU64::new(0);
/// The bytes held in a measurement are the low bits of `MEASURED`, up to 256 TiB.
const MEASUREMENT_SHIFT: u32 = 48;
const MEASURED_BYTES: u64 = (1 << MEASUREMENT_SHIFT) - 1;

thread_local! {
    /// The blocks this thread has asked for so far.
    static MINE: Cell<u64> = const { Cell::new(0) };
    /// The measurement this thread counts in: the one under way when it took its first block,
    /// or the one it started. 0 before its first block.
    static COUNTS_IN: Cell<u64> = const { Cell::new(0) };
}

/// Counts a block of `bytes` taken by the calling thread, and returns the measurement it is
/// counted in: the one under way if the thread counts in it, and otherwise 0.
fn take(bytes: usize) -> u64 {
    TAKEN.fetch_add(1, SeqCst);
    // A thread that is ending may have no thread-local left to count in.
    let _ = MINE.try_with(|mine| mine.set(mine.get() + 1));
    let held = HELD.fetch_add(bytes as u64, SeqCst) + bytes as u64;
    MOST.fetch_max(held, SeqCst);
    let ours = COUNTS_IN
        .try_with(|ours| {
            if ours.get() == 0 {
                ours.set(MEASURED.load(SeqCst) >> MEASUREMENT_SHIFT);
            }
            ours.get()
        })
        .unwrap_or(0);
    let bytes = bytes as u64;
    match MEASURED.try_update(SeqCst, SeqCst, |measured| {
        (measured >> MEASUREMENT_SHIFT == ours).then_some(measured + bytes)
    }) {
        Ok(measured) => {
            MOST_MEASURED.fetch_max(measured + bytes, SeqCst);
            ours
        }
        Err(_) => 0,
    }
}

/// The blocks the calling thread has asked for so far.
fn mine() -> u64 {
    MINE.with(Cell::get)
}

/// Counts a block of `bytes` given back, which was counted in measurement `counted_in`.
fn give(bytes: usize, counted_in: u64) {
    HELD.fetch_sub(bytes as u64, SeqCst);
    // A block counted in an earlier measurement, or in none, is not in this one's count.
    let _ = MEASURED.try_update(SeqCst, SeqCst, |measured| {
        (measured >> MEASUREMENT_SHIFT == counted_in).then(|| measured - bytes as u64)
    });
}

/// Starts a measurement and returns it. Until the next starts, it counts the blocks taken by
/// the calling thread and by every thread that takes its first block meanwhile, as the threads
/// of a pool made meanwhile do, while they are held. Blocks taken before, or by other threads,
/// are left out, and so is their giving back.
fn start_measuring() -> u64 {
    let measurement = (MEASURED.load(SeqCst) >> MEASUREMENT_SHIFT) + 1;
    MEASURED.store(measurement << MEASUREMENT_SHIFT, SeqCst);
    MOST_MEASURED.fetch_max(measurement << MEASUREMENT_SHIFT, SeqCst);
    COUNTS_IN.with(|ours| ours.set(measurement));
    measurement
}

/// The most held at once in `measurement`'s blocks since it started, or since the last
/// [`reset_most_measured`].
fn most_measured(measurement: u64) -> u64 {
    let most = MOST_MEASURED.load(SeqCst);
    assert_eq!(
        most >> MEASUREMENT_SHIFT,
        measurement,
        "another measurement started"
    );
    most & MEASURED_BYTES
}

/// Makes the most held in the measurement under way what it holds now.
fn reset_most_measured() {
    MOST_MEASURED.store(MEASURED.load(SeqCst), SeqCst);
}

/// The layout of a block of `layout` with room for its measurement before it, and where the
/// block starts in it: past a `u64`, at the block's alignment.
fn with_measurement(layout: Layout) -> Option<(Layout, usize)> {
    let offset = layout.align().max(size_of::<u64>());
    let size = layout.size().checked_add(offset)?;
    Some((Layout::from_size_align(size, offset).ok()?, offset))
}

/// Writes `block`'s measurement before it.
///
/// # Safety
///
/// `block` starts at the offset [`with_measurement`] gives in a block of the system's.
unsafe fn set_measurement(block: *mut u8, measurement: u64) {
    unsafe { block.cast::<u64>().sub(1).write(measurement) }
}

/// The measurement written before `block`.
///
/// # Safety
///
/// `block` was handed out by [`Counting`].
unsafe fn measurement_of(block: *mut u8) -> u64 {
    unsafe { block.cast::<u64>().sub(1).read() }
}

/// Takes a block of `layout` from `system`, asked for its layout with room for the
/// measurement, and counts it.
///
/// # Safety
///
/// As [`GlobalAlloc::alloc`].
unsafe fn take_from(layout: Layout, system: impl FnOnce(Layout) -> *mut u8) -> *mut u8 {
    let Some((outer, offset)) = with_measurement(layout) else {
        return ptr::null_mut();
    };
    let start = system(outer);
    if start.is_null() {
        return start;
    }
    let block = unsafe { start.add(offset) };
    unsafe { set_measurement(block, take(layout.size())) };
    block
}

// SAFETY: every call goes to the system allocator, for a block larger by the room for its
// measurement before it, at the block's alignment, so that the block keeps its alignment and
// the measurement is at an aligned `u64`; the counting only adds and subtracts sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { take_from(layout, |outer| System.alloc(outer)) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        unsafe { take_from(layout, |outer| System.alloc_zeroed(outer)) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        let (outer, offset) = with_measurement(layout).expect("the block was taken with room");
        give(layout.size(), unsafe { measurement_of(block) });
        unsafe { System.dealloc(block.sub(offset), outer) }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let (outer, offset) = with_measurement(layout).expect("the block was taken with room");
        let Some((resized, _)) = Layout::from_size_align(new_size, layout.align())
            .ok()
            .and_then(with_measurement)
        else {
            return ptr::null_mut();
        };
        let counted_in = unsafe { measurement_of(block) };
        let start = unsafe { System.realloc(block.sub(offset), outer, resized.size()) };
        if start.is_null() {
            return start;
        }
        let moved = unsafe { start.add(offset) };
        // Counted as a new block taken before the old one is given back, as a reallocation
        // that cannot grow in place copies.
        unsafe { set_measurement(moved, take(new_size)) };
        give(layout.size(), counted_in);
        moved
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Held while a test measures, so that the tests of this file measure one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn load(path: &str) -> Spot {
    Spot::load(format!("{}/{path}.toml", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Solves `spot` and returns the estimate and the most the solve held, the solution included:
/// the blocks taken by its threads while it ran, as [`start_measuring`] counts them.
fn measure(spot: &Spot, options: &SolveOptions) -> (MemoryEstimate, u64) {
    let estimate = estimate_memory(spot, options).unwrap();
    let measurement = start_measuring();
    let solution = solve(spot, options, |_| {}).unwrap();
    let most = most_measured(measurement);
    drop(solution);
    (estimate, most)
}

/// Checks the estimate against the measured peak, and prints both.
fn check(name: &str, spot: &Spot, options: &SolveOptions) {
    let (estimate, measured) = measure(spot, options);
    print_and_check_below(name, &estimate, measured);
    let ratio = estimate.heap_bytes as f64 / measured as f64;
    assert!(
        ratio <= 1.05,
        "{name}: the estimate, {} bytes, is more than 5% above the measured peak, \
         {measured}\n{estimate}",
        estimate.heap_bytes
    );
}

/// Checks the estimate of a solve on `options.threads` threads against the measured peak, as
/// the [file's documentation](self) says, and prints both.
fn check_threads(name: &str, spot: &Spot, options: &SolveOptions) {
    let (estimate, measured) = measure(spot, options);
    print_and_check_below(name, &estimate, measured);
    let allowed = measured + measured / 20 + 16_384 * options.threads as u64 + 65_536;
    assert!(
        estimate.heap_bytes <= allowed,
        "{name}: the estimate, {} bytes, is more than 5%, 16 KiB a thread and 64 KiB above the \
         measured peak, {measured}\n{estimate}",
        estimate.heap_bytes
    );
}

/// Prints the estimate and the measured peak, and checks that the estimate is not below it.
fn print_and_check_below(name: &str, estimate: &MemoryEstimate, measured: u64) {
    let ratio = estimate.heap_bytes as f64 / measured as f64;
    println!(
        "{name}: estimated {} bytes {}, measured {measured}, ratio {ratio:.4}; total with \
         allowances {}; by phase {}, {}, {}, {}",
        estimate.heap_bytes,
        estimate.peak_phase,
        estimate.total,
        estimate.building,
        estimate.iterating,
        estimate.measuring,
        estimate.finishing
    );
    assert!(
        estimate.heap_bytes >= measured,
        "{name}: the estimate, {} bytes, is below the measured peak, {measured}\n{estimate}",
        estimate.heap_bytes
    );
}

/// Two measurements and a third at the end, so that the solve holds two profiles at once, on one
/// thread.
fn capped(iterations: u64) -> SolveOptions {
    SolveOptions {
        target: None,
        max_iterations: iterations,
        check_every: 10,
        threads: 1,
        ..SolveOptions::default()
    }
}

#[test]
fn the_estimate_covers_what_a_solve_allocates_and_is_within_five_percent() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let spots = [
        (
            "river deep_high_spr",
            "../../reference/spots/river/deep_high_spr",
            25,
        ),
        ("turn_small", "tests/data/turn_small", 25),
        ("turn_srp", "benches/data/turn_srp", 12),
        ("flop_small", "tests/data/flop_small", 12),
    ];
    for (name, path, iterations) in spots {
        check(name, &load(path), &capped(iterations));
    }
    // One measurement only: the estimate counts one profile.
    let spot = load("tests/data/turn_small");
    let (estimate, _) = measure(&spot, &capped(10));
    assert_eq!(estimate.profiles_held, 1);
    check("turn_small, measured once", &spot, &capped(10));
    // To the default target, as the solve runs by default.
    let to_target = SolveOptions {
        threads: 1,
        ..SolveOptions::default()
    };
    check("turn_small, to its target", &spot, &to_target);
}

#[test]
fn on_several_threads_the_estimate_covers_what_a_solve_allocates() {
    // More threads than the CI's cores, so that the threads interleave there too.
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let on = |threads: usize, iterations: u64| SolveOptions {
        threads,
        ..capped(iterations)
    };
    for threads in [2, 4, 16] {
        for (name, path, iterations) in [
            ("turn_small", "tests/data/turn_small", 25),
            ("flop_small", "tests/data/flop_small", 12),
        ] {
            let name = format!("{name}, {threads} threads");
            check_threads(&name, &load(path), &on(threads, iterations));
        }
    }
    check_threads(
        "turn_srp, 16 threads",
        &load("benches/data/turn_srp"),
        &on(16, 12),
    );
    // A river spot has no chance node to split, so it makes no pool and holds what it holds on
    // one thread, within the bounds of one thread.
    let river = load("../../reference/spots/river/deep_high_spr");
    let one = estimate_memory(&river, &capped(25)).unwrap();
    let many = estimate_memory(&river, &on(16, 25)).unwrap();
    assert_eq!((many.threads, many.thread_pool), (1, 0));
    assert_eq!(many.heap_bytes, one.heap_bytes);
    check("river deep_high_spr, 16 threads", &river, &on(16, 25));
}

#[test]
fn on_64_threads_the_estimate_covers_what_a_solve_allocates() {
    // The pool's allowance grows with the thread count and the solve's own memory does not, so
    // an allowance short of what a pool's thread takes shows at many threads first: at 6 KiB a
    // thread the estimate of this solve was about 26 kB (25.6–26.7 kB across runs) below the
    // measured peak on 64 threads, and above it on 32 (#115). rayon makes a pool of 64 threads on a machine with fewer
    // cores, so the test runs on any machine, the threads interleaving there.
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let spot = load("tests/data/turn_small");
    for threads in [32, 64] {
        let options = SolveOptions {
            threads,
            ..capped(25)
        };
        check_threads(&format!("turn_small, {threads} threads"), &spot, &options);
    }
}

#[test]
fn after_the_first_iteration_an_iteration_asks_for_no_memory() {
    // The estimate counts the CFR walk's working memory as kept by the solver from its first
    // iteration on. So, once the first iteration has sized it, an iteration takes nothing
    // beyond what the solver already holds: the thread that walks asks for no block at all,
    // not even one it gives straight back. The count is this thread's own, because other
    // threads of the test's process may allocate meanwhile, which the lock cannot stop: the
    // harness when another test ends, and the threads of an earlier test's pool as they end.
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for path in ["tests/data/turn_small", "tests/data/flop_small"] {
        let game = PostflopGame::from_spot(&load(path)).unwrap();
        let mut solver = VectorCfr::new(game, Schedule::Discounted(Dcfr::default()));
        solver.iterate();
        let before = mine();
        for _ in 0..3 {
            solver.iterate();
        }
        assert_eq!(mine(), before, "{path}");
    }
}

#[test]
fn after_the_first_iteration_the_walks_on_several_threads_ask_for_no_memory() {
    // On several threads the solver keeps a workspace for each outcome of the chance nodes it
    // splits, which the first iteration sizes, and rayon holds each task of a split on the
    // stack of the thread that forks it. So once the first iteration in a pool has sized the
    // workspaces, the walks take nothing.
    //
    // Here the walks run on the pool's threads, so the count has to be the whole process's,
    // and the process is not held to nothing: a thread of the pool registers an epoch record
    // with rayon's queues the first time it steals a task, in whichever iteration the machine
    // lets it, which the estimate counts under the pool (`POOL_THREAD_BYTES`); and, as on one
    // thread, the harness and the threads of an earlier test's pool may allocate meanwhile. On
    // a machine with fewer cores than the pool has threads, an iteration held to nothing at
    // all failed for 1,564 bytes. What holds on any machine is that, over many iterations,
    // the blocks asked for are at most a few per thread of the pool, however many the
    // iterations, and what is held grows by no more than the pool's allowance for its threads:
    // a walk that asked for one block an iteration would ask for more. On the flop spot, whose
    // iterations are slower and so fewer here, a block per child of a split would.
    //
    // The iterations run in one call into the pool. The solve calls into its pool once per
    // iteration, and that call queues a job, which takes a block of rayon's queue every few
    // dozen calls.
    const THREADS: u64 = 8;
    /// More than the process asks for per thread of the pool, apart from the walks.
    const BLOCKS_PER_THREAD: u64 = 4;
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let pool = ThreadPoolBuilder::new()
        .num_threads(THREADS as usize)
        .build()
        .unwrap();
    for (path, iterations) in [("tests/data/turn_small", 200), ("tests/data/flop_small", 5)] {
        let game = PostflopGame::from_spot(&load(path)).unwrap();
        let mut solver = VectorCfr::new(game, Schedule::Discounted(Dcfr::default()));
        pool.install(|| {
            solver.iterate();
            let before = HELD.load(SeqCst);
            MOST.store(before, SeqCst);
            let taken = TAKEN.load(SeqCst);
            for _ in 0..iterations {
                solver.iterate();
            }
            let blocks = TAKEN.load(SeqCst) - taken;
            let grown = MOST.load(SeqCst) - before;
            println!(
                "{path}, {THREADS} threads: {blocks} blocks asked for and {grown} bytes more \
                 held in {iterations} iterations after the first"
            );
            assert!(
                blocks <= THREADS * BLOCKS_PER_THREAD,
                "{path}: {blocks} blocks asked for in {iterations} iterations"
            );
            assert!(
                grown <= THREADS * POOL_THREAD_BYTES,
                "{path}: the most held grew by {grown} bytes in {iterations} iterations"
            );
        });
    }
}

#[test]
fn under_compressed_storage_after_the_first_iteration_an_iteration_asks_for_no_memory() {
    // The test above, for a solver with compressed storage, whose updates work in the walk's
    // buffers and in the rows.
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for path in ["tests/data/turn_small", "tests/data/flop_small"] {
        let game = PostflopGame::from_spot(&load(path)).unwrap();
        let schedule = Schedule::Discounted(Dcfr::default());
        let mut solver = VectorCfr::<_, CompressedStorage>::with_storage(game, schedule);
        solver.iterate();
        let before = mine();
        for _ in 0..3 {
            solver.iterate();
        }
        assert_eq!(mine(), before, "{path}");
    }
}

/// `capped(iterations)` with compressed storage.
fn compressed(iterations: u64) -> SolveOptions {
    SolveOptions {
        compressed_storage: true,
        ..capped(iterations)
    }
}

#[test]
fn under_compressed_storage_the_estimate_covers_what_a_solve_allocates_and_is_within_five_percent()
{
    // The spots of the tests above on one thread, unmerged and merged, with compressed storage:
    // the same bounds, and regrets and strategy sums in half the bytes.
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let spots = [
        (
            "river deep_high_spr",
            "../../reference/spots/river/deep_high_spr",
            25,
        ),
        ("turn_small", "tests/data/turn_small", 25),
        ("turn_srp", "benches/data/turn_srp", 12),
        ("flop_small", "tests/data/flop_small", 12),
        ("flop_monotone", "tests/data/flop_monotone", 12),
        ("turn_four_flush", "tests/data/turn_four_flush", 25),
    ];
    for (name, path, iterations) in spots {
        let spot = load(path);
        let full = estimate_memory(&spot, &capped(iterations)).unwrap();
        let half = estimate_memory(&spot, &compressed(iterations)).unwrap();
        assert!(half.compressed && !full.compressed, "{name}");
        assert_eq!(2 * half.regrets_and_sums, full.regrets_and_sums, "{name}");
        check(
            &format!("{name}, compressed"),
            &spot,
            &compressed(iterations),
        );
    }
}

#[test]
fn under_compressed_storage_on_several_threads_the_estimate_covers_what_a_solve_allocates() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for threads in [2, 16] {
        for (name, path, iterations) in [
            ("turn_small", "tests/data/turn_small", 25),
            ("flop_small", "tests/data/flop_small", 12),
            ("flop_monotone", "tests/data/flop_monotone", 12),
        ] {
            let options = SolveOptions {
                threads,
                ..compressed(iterations)
            };
            let name = format!("{name}, compressed, {threads} threads");
            check_threads(&name, &load(path), &options);
        }
    }
}

#[test]
#[ignore = "slow"]
fn under_compressed_storage_the_estimate_covers_what_the_flop_benchmark_spot_allocates() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let spot = load("benches/data/flop_srp");
    check("flop_srp, compressed", &spot, &compressed(12));
    let options = SolveOptions {
        threads: 16,
        ..compressed(12)
    };
    check_threads("flop_srp, compressed, 16 threads", &spot, &options);
}

#[test]
#[ignore = "slow"]
fn the_estimate_covers_what_the_flop_benchmark_spot_allocates() {
    // About 1 GB, and a few minutes in a test build.
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    check("flop_srp", &load("benches/data/flop_srp"), &capped(12));
}

#[test]
#[ignore = "slow"]
fn on_16_threads_the_estimate_covers_what_the_flop_benchmark_spot_allocates() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let options = SolveOptions {
        threads: 16,
        ..capped(12)
    };
    let spot = load("benches/data/flop_srp");
    check_threads("flop_srp, 16 threads", &spot, &options);
    let one = estimate_memory(&spot, &capped(12)).unwrap();
    let many = estimate_memory(&spot, &options).unwrap();
    println!(
        "flop_srp: estimated {} bytes more on 16 threads than on one",
        many.heap_bytes - one.heap_bytes
    );
}

#[test]
fn the_estimate_covers_what_a_merged_solve_allocates_and_is_within_five_percent() {
    // Spots that a relabelling of the suits keeps, which the solve iterates on their merged
    // games, with the bounds of one thread; and the benchmark's turn spot with merging off,
    // which the default now merges.
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for (name, iterations) in [
        ("flop_monotone", 12),
        ("flop_two_tone", 12),
        ("turn_four_flush", 25),
    ] {
        let spot = load(&format!("tests/data/{name}"));
        let estimate = estimate_memory(&spot, &capped(iterations)).unwrap();
        assert!(estimate.merged, "{name}");
        check(name, &spot, &capped(iterations));
    }
    let off = SolveOptions {
        merge_isomorphic: false,
        ..capped(12)
    };
    let spot = load("benches/data/turn_srp");
    assert!(!estimate_memory(&spot, &off).unwrap().merged);
    check("turn_srp, merging off", &spot, &off);
}

#[test]
fn on_several_threads_the_estimate_covers_what_a_merged_solve_allocates() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for threads in [2, 16] {
        for (name, iterations) in [("flop_monotone", 12), ("turn_four_flush", 25)] {
            let options = SolveOptions {
                threads,
                ..capped(iterations)
            };
            let spot = load(&format!("tests/data/{name}"));
            check_threads(&format!("{name}, {threads} threads"), &spot, &options);
        }
    }
}

/// Solves `spot`, saves the solution once with each of `saves`, and checks each save's estimate
/// against the most held while it saved of what was taken from the solve on: the solution and
/// the save's own, counted as [`start_measuring`] counts them. The estimate must never be
/// below, and within `factor` of it.
fn check_saves(
    name: &str,
    spot: &Spot,
    options: &SolveOptions,
    saves: &[SaveOptions],
    factor: f64,
) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("memory_estimate");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.pksol"));
    let measurement = start_measuring();
    let solution = solve(spot, options, |_| {}).unwrap();
    for save in saves {
        let name = format!("{name}, to the {}", save.last_street);
        let estimate = estimate_save_memory(spot, options, save).unwrap();
        reset_most_measured();
        pk_postflop::save(&solution, &path, save).unwrap();
        let measured = most_measured(measurement);
        let ratio = estimate.heap_bytes as f64 / measured as f64;
        println!(
            "{name}: save estimated {} bytes {}, measured {measured}, ratio {ratio:.4}; total \
             with allowances {}; by phase {}, {}, {}, {}, {}",
            estimate.heap_bytes,
            estimate.peak_phase,
            estimate.total,
            estimate.quantizing_phase,
            estimate.measuring_phase,
            estimate.evaluating_phase,
            estimate.compressing_phase,
            estimate.writing_phase
        );
        assert!(
            estimate.heap_bytes >= measured,
            "{name}: the save estimate, {} bytes, is below the measured peak, {measured}\n\
             {estimate}",
            estimate.heap_bytes
        );
        assert!(
            ratio <= factor,
            "{name}: the save estimate, {} bytes, is more than {factor} times the measured \
             peak, {measured}\n{estimate}",
            estimate.heap_bytes
        );
    }
}

/// Every street, and up to the turn when the spot has more than the river.
fn saves(spot: &Spot) -> Vec<SaveOptions> {
    let mut saves = vec![SaveOptions::default()];
    if spot.street() < Street::River {
        saves.push(SaveOptions {
            last_street: Street::Turn,
        });
    }
    saves
}

#[test]
fn the_save_estimate_covers_what_a_save_allocates() {
    // What a save holds does not depend on how far the solve went, so two iterations do.
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for (name, path) in [
        (
            "river deep_high_spr",
            "../../reference/spots/river/deep_high_spr",
        ),
        ("turn_small", "tests/data/turn_small"),
        ("turn_srp", "benches/data/turn_srp"),
        ("flop_small", "tests/data/flop_small"),
        ("flop_monotone", "tests/data/flop_monotone"),
    ] {
        let spot = load(path);
        check_saves(name, &spot, &capped(2), &saves(&spot), 1.25);
    }
}

#[test]
#[ignore = "slow"]
fn the_save_estimate_covers_what_a_save_of_the_benchmark_flop_allocates() {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let spot = load("benches/data/flop_srp");
    check_saves("flop_srp", &spot, &capped(2), &saves(&spot), 1.25);
}
