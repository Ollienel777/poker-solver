# Benchmarks

What the postflop solver's hot paths cost, where an iteration spends its time, and what each optimization changes. The working rule is that nothing is optimized until a benchmark shows it matters, so each performance PR adds its before-and-after rows to [the log of changes](#log-of-changes) below, measured as [the machine section](#the-machine-and-how-far-to-trust-a-number) describes.

## Running them

```bash
cargo bench -p pk-postflop                           # everything, about 10 minutes
cargo bench -p pk-postflop --bench solve -- turn_srp # one spot
cargo bench -p pk-postflop --bench terminal          # the sweeps alone
cargo bench -p pk-preflop                            # a preflop iteration and its deal, about 3 minutes
```

The preflop benchmarks are described in [their own section](#a-preflop-iteration-111). Criterion keeps its reports in `target/criterion`, and a later run prints its change against the last one on the same machine.

## The spots

Two spots are fixed in `crates/postflop/benches/data`, so that every number below is of the same work (DECISIONS P40). Their ranges are illustrative, a BTN-against-BB single-raised pot written for these files, not taken from any source. Each benchmark checks the hand counts and the public tree's size before it times anything, so a change to the tree builder or to a file fails loudly instead of changing the benchmark.

| Spot | Board | Pot, stack | Tree | Hands (OOP, IP) | Betting nodes | Public nodes | Player nodes | Boards | Memory estimate |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `turn_srp` | Qs8s3d 2d | 11bb, 94.75bb | turn and river: bets of 0.5 and 1 pot, a raise to 3×, all-in; one raise a street | 313, 291 | 384 | 16,317 | 5,776 | 49 | 116 MB; 110.9 MB merged, as the solve runs since #39; 79.0 MB since #41, and 64.5 MB with 16-bit storage |
| `flop_srp` | Qs8s3d | 5.5bb, 97.5bb | every street: one bet of 0.5 pot, no raise | 318, 295 | 117 | 191,844 | 85,264 | 1,226 | 1.15 GB; 969 MB merged, as the solve runs since #39; 613 MB since #41, and 478 MB with 16-bit storage |

`flop_srp` is also tree (a) of [what a real flop solve costs](#what-a-real-flop-solve-costs).

## The machine, and how far to trust a number

An AMD Ryzen 7 7730U laptop (8 cores, 16 threads, 16 MB of L3), 16 GB of RAM, Windows 11 (10.0.26200), Rust 1.100.0, built with the release profile (fat LTO, one codegen unit). Every number here is on one thread unless it says otherwise. The solve runs on all the machine's threads by default since #40; the benchmarks call `pk_cfr` outside any rayon pool, so they run on one thread as before.

The machine runs other work, and its speed moves with it: on 2026-11-24 the same `flop_srp` iteration took from 1.9 s to 3.0 s over one afternoon, on unchanged code, and `turn_srp` from 0.16 s to 0.27 s. Criterion's intervals are within one run and do not show this. So:

- Compare a change by building both versions and running them back to back, alternating, three times or more, and compare the minima as well as the medians. A difference under about 10% needs that to be believed.
- Do not compare a new number with the baseline table below from another day.
- Each row of the log of changes says how it was measured.

A change meant to leave every number alone is checked with the example `fingerprint` (DECISIONS P49), which prints hashes of the bits of everything a solve computes: run it on the same spots and iteration counts before and after the change, on this machine, and the outputs must match line for line. Its header lists what it covers; #87 ran it on `deep_high_spr`, `four_flush` and `wet_oop_polarized` (200 iterations each), `turn_small` and `turn_medium` (100), `flop_small` (30), `flop_tiny` (100), `turn_srp` (12) and `flop_srp` (4). With `--threads <n>` it runs everything in a rayon pool of `n` threads, and its output does not name the count, so a change to the parallel walks is checked by comparing the outputs at several counts with each other and with the output before the change; #40 did so at 1, 2, 8 and 16 threads, and without the option, on those spots.

```bash
cargo run --release -p pk-postflop --example fingerprint -- crates/postflop/tests/data/turn_small.toml 100
cargo run --release -p pk-postflop --example fingerprint -- crates/postflop/tests/data/turn_small.toml 100 --threads 16
```

## Baseline

2026-11-24, commit `b43ce4e` (the public tree of #36), before any M4 optimization. Criterion's estimate, with its 95% interval for the long ones.

| Benchmark | `turn_srp` | `flop_srp` |
| --- | --- | --- |
| build the betting tree | 82 µs | 24 µs |
| build the game: the public tree, and the hands on every board | 9.8 ms | 200 ms |
| build the solver: a row of regrets and sums at every player node | 15.0 ms | 341 ms |
| one DCFR iteration, both players | 224 ms (216–232) | 2.69 s (2.65–2.72) |
| the average strategy | 12.9 ms | 147 ms |
| one best response (OOP) | 101 ms | 1.29 s (1.27–1.31) |
| one exploitability measurement: both values and both best responses | 371 ms (366–377) | 4.68 s (4.58–4.79) |

Terminal evaluation, on one river board:

| Benchmark | Hands (OOP, IP) | Time |
| --- | --- | --- |
| fold, full ranges | 1,081, 1,081 | 10.9 µs |
| showdown, full ranges | 1,081, 1,081 | 24.1 µs |
| ranking a river board's hands (`BoardHands::new`) | 1,081, 1,081 | 444 µs |
| fold, a river of `turn_srp` (7h) | 301, 284 | 2.91 µs |
| showdown, the same river | 301, 284 | 6.41 µs |
| through the game: a fold on the spot's own board, evaluated directly | 313, 291 | 2.94 µs |
| through the game: a fold on that river, with the gather and the scatter | 313, 291 | 4.10 µs |
| through the game: a showdown on that river, with the gather and the scatter | 313, 291 | 7.33 µs |

On the same afternoon, between runs, an iteration of `turn_srp` outside criterion took 0.165–0.27 s and one of `flop_srp` 1.9–3.0 s; the criterion run above was in the slower part of that range.

## Log of changes

One row per benchmark a change moves, newest last. "Before" and "after" are measured in the same session as the machine section asks, and the exploitability column records the check that the change did not make the test spots worse.

| Date | Change | Benchmark | Before | After | Change | How measured | Exploitability |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-11-24 | Baseline, `b43ce4e` | (the tables above) | | | | criterion, one run | |
| 2026-11-24 | #87: the walks keep their working memory, the game lists the hands each card rules out, and keeps room for the gather and the scatter | `turn_srp`, one iteration | 0.162 s (median 0.168) | 0.128 s (0.131) | −21% (−22%) | alternating builds, below | every result bit for bit the same: `fingerprint` on 9 spots |
| 2026-11-24 | #87 | `turn_srp`, one best response | 0.0741 s (0.0794) | 0.0628 s (0.0653) | −15% (−18%) | alternating builds, below | the same |
| 2026-11-24 | #87 | `turn_srp`, one exploitability measurement | 0.276 s (0.288) | 0.237 s (0.249) | −14% (−14%) | alternating builds, below | the same |
| 2026-11-24 | #87 | `flop_srp`, one iteration | 2.30 s (2.55) | 1.74 s (1.88) | −25% (−26%) | alternating builds, below | the same |
| 2026-11-24 | #87 | `flop_srp`, one best response | 1.14 s (1.25) | 0.86 s (0.93) | −24% (−26%) | alternating builds, below | the same |
| 2026-11-24 | #87 | `flop_srp`, one exploitability measurement | 4.04 s (4.36) | 3.25 s (3.42) | −20% (−22%) | alternating builds, below | the same |
| 2026-11-24 | #87 | `turn_srp`, allocations in an iteration | 147,260 | 0, and 63 in the first | | counting allocator | the same |
| 2026-11-24 | #87 | `flop_srp`, allocations in an iteration | 1,788,758 | 0, and 75 in the first | | counting allocator | the same |
| 2026-11-24 | #87 | allocations in an exploitability measurement, `turn_srp` and `flop_srp` | 203,646 and 2,469,090 | 5,918 and 85,448, nearly all the two best responses' own strategies | −97% | counting allocator | the same |
| 2026-11-24 | #87 | a solve's peak heap, release build: `flop_srp`, `turn_srp`, `deep_high_spr` | 1,042.32 MB, 91.62 MB, 548 kB | 1,042.52 MB, 91.86 MB, 695 kB | +0.02%, +0.26%, +27% | `tests/memory_estimate.rs` on both builds | the same |
| 2026-11-24 | #87 | `turn_srp`, 8 independent solvers: throughput against one, and iterations a second in all | 5.8× (5.7–6.0), 26.2 a second | 6.2× (6.0–6.4), 37.8 a second | +44% iterations a second | alternating builds, below; one core taken by another job | the same |
| 2026-11-25 | #40: on several threads the walks run the children of the first chance node on each line as rayon tasks, and add up their values in outcome order | `flop_srp`, one iteration, 16 threads (8 threads) | 1.978 s (median 2.094), one thread, `1c5e114` | 0.237 s (0.271); 0.340 s (0.370) | 8.34× (7.74×); 5.82× (5.66×) | alternating builds, below | every result bit for bit the same: `fingerprint` on 9 spots at 1, 2, 8 and 16 threads and without `--threads` |
| 2026-11-25 | #40 | `flop_srp`, one best response, 16 threads (8 threads) | 0.956 s (1.051) | 0.116 s (0.129); 0.163 s (0.178) | 8.22× (8.12×); 5.86× (5.91×) | alternating builds, below | the same |
| 2026-11-25 | #40 | `flop_srp`, one exploitability measurement, 16 threads (8 threads) | 3.627 s (3.720) | 0.462 s (0.533); 0.616 s (0.666) | 7.85× (6.98×); 5.89× (5.58×) | alternating builds, below | the same |
| 2026-11-25 | #40 | `turn_srp`, one iteration, 16 threads (8 threads) | 0.1445 s (0.1550) | 0.0294 s (0.0351); 0.0327 s (0.0390) | 4.92× (4.42×); 4.42× (3.97×) | alternating builds, below | the same |
| 2026-11-25 | #40 | `turn_srp`, one best response, 16 threads (8 threads) | 0.0718 s (0.0786) | 0.0116 s (0.0177); 0.0167 s (0.0200) | 6.16× (4.44×); 4.30× (3.93×) | alternating builds, below | the same |
| 2026-11-25 | #40 | `turn_srp`, one exploitability measurement, 16 threads (8 threads) | 0.2817 s (0.3356) | 0.0523 s (0.0679); 0.0601 s (0.0733) | 5.38× (4.94×); 4.69× (4.58×) | alternating builds, below | the same |
| 2026-11-25 | #40 | one iteration on one thread, `flop_srp` and `turn_srp` | 1.978 s (2.094), 0.1445 s (0.1550) | 2.008 s (2.090), 0.1460 s (0.1584) | +1.5% (−0.2%), +1.0% (+2.2%) | alternating builds, below | the same |
| 2026-11-25 | #40 | `flop_srp` solved to 0.3% of the pot: 80 iterations, ending at 0.2534% | 206.2 s, one thread, `1c5e114` | 196.6 s on one thread; 35.5 s on 16 | 5.8× on 16 threads | `solve_spot`, one run each, back to back; on 16 threads, iterations 20 to 30 took 11.3 s against about 3.5 s for every other ten, a stall of the machine | the same solve, iteration for iteration |
| 2026-11-25 | #40 | peak resident memory of those solves | 1.08 GB | 1.08 GB on one thread, 1.10 GB on 16 | +2% on 16 threads | `solve_spot` | the same |
| 2026-11-25 | #40 | a solve's peak heap on 16 threads against one, release build: `flop_srp`, `turn_srp` | 1,042.52 MB, 91.86 MB | 1,050.67 MB, 98.03 MB | +8.14 MB (+0.78%), +6.17 MB (+6.7%): the workspaces of the 49 and 48 outcomes, the pool and the outcomes' values | `tests/memory_estimate.rs`, its tests on one thread and on several | the same |
| 2026-11-25 | #40 | allocations in an iteration on several threads, `turn_small` and `flop_small` on 8 | | 0 after the first, in one call into the pool | | counting allocator, `tests/memory_estimate.rs` | the same |
| 2026-11-25 | #39: the solver iterates on the merged game, which deals once each class of turn or river cards that a symmetry of the suits makes alike; every measurement and the solution stay on the full tree | `flop_srp`, one iteration, 1 thread (16 threads) | 1.672 s (median 1.780); 0.1879 s (0.1987), `f4e3d6f` | 1.019 s (1.071); 0.1129 s (0.1226) | 1.64× (1.66×); 1.66× (1.62×) | alternating builds, below | within rounding of the full solve: the checks of DECISIONS P60; the reference comparison passes on the 7 gate spots |
| 2026-11-25 | #39 | `monotone_pot`, one iteration, 1 thread (16) | 2.507 s (2.593); 0.2918 s (0.3092) | 0.715 s (0.769); 0.0963 s (0.1025) | 3.50× (3.37×); 3.03× (3.02×) | alternating builds, below | the same |
| 2026-11-25 | #39 | `two_tone_raked`, one iteration, 1 thread (16) | 2.504 s (2.651); 0.2536 s (0.2744) | 1.258 s (1.533); 0.1515 s (0.1686) | 1.99× (1.73×); 1.67× (1.63×) | alternating builds, below | the same |
| 2026-11-25 | #39 | `paired_raise`, one iteration, 1 thread (16) | 1.308 s (1.437); 0.1414 s (0.1512) | 0.797 s (0.857); 0.0894 s (0.1002) | 1.64× (1.68×); 1.58× (1.51×) | alternating builds, below | the same |
| 2026-11-25 | #39 | `turn_srp`, one iteration, 1 thread (16) | 0.1301 s (0.1339); 0.0216 s (0.0243) | 0.0938 s (0.0958); 0.0174 s (0.0190) | 1.39× (1.40×); 1.24× (1.28×) | alternating builds, below | the same |
| 2026-11-25 | #39 | `dry_rainbow`, which nothing merges, one iteration, 1 thread (16) | 2.844 s (3.031); 0.2519 s (0.2844) | 2.873 s (3.011); 0.2472 s (0.2609) | 0.99× (1.01×); 1.02× (1.09×) | alternating builds, below | every result bit for bit the same |
| 2026-11-25 | #39 | one exploitability measurement, the average strategy built on the full tree included, 1 thread (16): `flop_srp`, `monotone_pot` | 3.362 s, 4.857 s; 0.597 s, 0.971 s | 3.382 s, 5.034 s; 0.613 s, 0.920 s | 0.99×, 0.96×; 0.97×, 1.06× | alternating builds, below; the other spots from 0.97× to 1.19× | the same |
| 2026-11-25 | #39 | building the average strategy on the full tree, a part of the measurement, 1 thread (16): `flop_srp`, `monotone_pot` | 0.242 s, 0.322 s; 0.215 s, 0.292 s | 0.278 s, 0.427 s; 0.230 s, 0.333 s | 0.87×, 0.75×; 0.94×, 0.88× | a second run of alternating builds, with the expansion as committed | the same |
| 2026-11-25 | #39, with P63 | `flop_srp` solved to 0.3% of the pot on 16 threads: 80 iterations, ending at 0.2534% (merged 0.2530%) | 21.1 s, `c1e173a` | 16.2 s | 1.30×: the 8 measurements are on the full tree and no faster | `solve_spot`, two runs each in alternating order, the machine idle: 21.10 and 21.15 s; 16.45 and 16.01 s. Single runs the day before, back to back, gave 25.7 s and 15.7 s | the same stopping iteration |
| 2026-11-25 | #39, with P63 | `monotone_pot` solved to 0.3% of the pot on 16 threads: 90 iterations, ending at 0.2548% (merged 0.2552%) | 32.3 s, `c1e173a` | 17.6 s | 1.84×: the 9 measurements are now about half the solve | `solve_spot`, two runs each in alternating order, the machine idle: 32.46 and 32.10 s; 17.62 and 17.51 s. Single runs the day before gave 34.2 s and 16.6 s | the same stopping iteration |
| 2026-11-25 | #39, with P63 | peak resident memory of those solves, `flop_srp` and `monotone_pot` | 1.10 GB, 1.55 GB | 921 to 924 MB, 1.07 GB | −16%, −31% | `solve_spot` | |
| 2026-11-25 | #39 | memory estimate on 16 threads, total (heap): `flop_srp`, `monotone_pot` | 1.16 GB (1.05 GB), 1.62 GB (1.49 GB) | 969 MB (881 MB), 1.12 GB (1.02 GB) | −17%, −31% | `solve_spot --estimate`, with the alike hands of the next row | |
| 2026-11-25 | #39, DECISIONS P63: at each terminal and chance node the merged walk gives the hands a node's stabilizer maps onto one another their first hand's value, so that they stay alike bit for bit | one merged iteration, `flop_srp` and `monotone_pot`, 1 thread (16) | 1.126 s, 0.771 s; 0.1094 s, 0.0796 s, `49b31d8` | 1.169 s, 0.805 s; 0.1092 s, 0.0823 s | +3.8%, +4.4%; 0%, +3.4% by the minima; +3.2%, +2.6%; +7.7%, +4.3% by the medians | alternating builds, 4 rounds, 4 timings a round, the machine idle; on 16 threads the rounds' minima overlap and single timings spread by 15% | unmerged results bit for bit the same; merged `flop_srp` and `monotone_pot` change in their last bits |
| 2026-11-25 | #41, DECISIONS P64: a solve holds one average-strategy profile at a time, its best responses keep no strategy, and the game is moved into the solution instead of copied | a solve's peak heap on 16 threads, 12 iterations: `flop_srp`, `turn_srp`, `monotone_pot` | 877.3 MB, 87.1 MB, 1,019.0 MB, `404cad9` | 547.5 MB, 57.4 MB, 552.8 MB | −38%, −34%, −46% | counting allocator, a program outside the repository built against both, and `tests/memory_estimate.rs`; the estimate 0.4% above the peak on both builds | every result bit for bit the same: `fingerprint` on the 9 spots without merging, with no pool and on 16 threads, against the outputs from before every optimization, and merged on 1, 3 and 16 threads against `404cad9`'s, on those spots and the 10 merged ones: the six test spots written for the merging, both benchmark spots, `monotone_pot` and `paired_raise` |
| 2026-11-25 | #41 | memory estimate on 16 threads, total (heap): `flop_srp`, `turn_srp`, `monotone_pot` | 969 MB (881 MB), 111 MB (87.5 MB), 1.12 GB (1.02 GB) | 613 MB (550 MB), 79.0 MB (57.7 MB), 615 MB (555 MB) | −37%, −29%, −45% | `solve_spot --estimate` | the same |
| 2026-11-25 | #41, DECISIONS P65, P66: 16-bit storage, `SolveOptions::compressed_storage`, off by default | a solve's peak heap on 16 threads, 12 iterations: `flop_srp`, `turn_srp`, `monotone_pot` | 547.5 MB, 57.4 MB, 552.8 MB, with `f32` storage | 420.8 MB, 43.8 MB, 466.4 MB | −23%, −24%, −16%; the regrets and strategy sums halved, 254.4 MB to 127.2 MB on `flop_srp` | counting allocator, as above | not the same numbers: [16-bit storage](#16-bit-storage-41) |
| 2026-11-25 | #41 | memory estimate on 16 threads, total (heap): `flop_srp`, `turn_srp`, `monotone_pot` | 613 MB (550 MB), 79.0 MB (57.7 MB), 615 MB (555 MB), with `f32` storage | 478 MB (422 MB), 64.5 MB (43.9 MB), 523 MB (468 MB) | −22%, −18%, −15% | `solve_spot --estimate --compressed` | |
| 2026-11-25 | #41 | iterations to 0.3% of the pot by the default solve, 19 spots | | the same under both storages on 17; with 16-bit storage 30 fewer on `deep_high_spr` (320) and 10 fewer on `flop_small` (50) | | [16-bit storage](#16-bit-storage-41) | a floor of 0.0002% to 0.003% of the pot where `f32` goes on |
| 2026-11-25 | #41 | one iteration, `flop_srp` and `monotone_pot`, 1 thread (16 threads), option off | 1.154 s, 0.781 s; 0.1109 s, 0.0794 s, `404cad9` | 1.147 s, 0.749 s; 0.1073 s, 0.0792 s | −0.6%, −4.0%; −3.3%, −0.3% by the minima: within the noise | alternating builds, 4 rounds, below; single invocations spread by 3–16% | the same |
| 2026-11-25 | #41 | one iteration, `flop_srp` and `monotone_pot`, 1 thread (16 threads), option on against off | 1.147 s, 0.749 s; 0.1073 s, 0.0792 s | 1.381 s, 0.934 s; 0.1332 s, 0.0964 s | +20%, +25%; +24%, +22% | the same runs | [16-bit storage](#16-bit-storage-41) |
| 2026-11-25 | #41 | solves to 0.3% of the pot on 16 threads, `flop_srp` and `monotone_pot`: wall time, peak resident memory | 15.7 s and 919 MB, 17.0–17.8 s and 1.07 GB, `404cad9` | off: 15.3–15.6 s and 574 MB, 16.9–17.1 s and 581 MB; on: 17.2–17.5 s and 444 MB, 18.5–18.9 s and 491 MB | off −38% and −46% resident; on −52% and −54%, 10% to 15% more time than off | `solve_spot`, two runs each in alternating order | the same stopping iteration |

How #39 was measured. The program of #87 and #40, outside the repository, built against `f4e3d6f` and against the change, times on each spot, inside a rayon pool of the thread count timed, after 6 warm-up iterations in the pool: an iteration, then a measurement as the solve makes it, the average strategy on the full public tree (the solver's own on `f4e3d6f`, the merged average expanded through the counterparts on the change) and its exploitability, again and again. The two builds ran back to back in 4 rounds of alternating order (old, new, new, old), on one thread and on 16 in each, with 7 timings of each step a round on `turn_srp` and 3 on the flops. The machine was otherwise idle. `dry_rainbow`, whose deal no relabelling keeps, runs the full game on both builds and is the check that the rest of the code costs nothing; it came within 2% by the minima. The rows of the average strategy alone are a second run of the same kind, on `flop_srp` and `monotone_pot`, with the expansion as committed, which writes a node on a path of representatives straight from the solver's row; the first run, without that, had it 16% and 24% slower on one thread, and in that second run, on a slower afternoon, the iterations came out 1.72× and 3.41× on one thread and 1.63× and 3.14× on 16, as in the first. Each row gives the minimum of the timings and, in brackets, their median.

What a measurement costs against an iteration has changed: on `flop_srp` it was 2.0 iterations on one thread and 3.2 on 16, and is now 3.3 and 5.4; on `monotone_pot` it was 1.9 and 3.3 and is now 7.0 and 9.6. So at one measurement every 10 iterations, a merged `monotone_pot` solve on 16 threads spends about half its time measuring, as the whole solves above show. The measurement walks the full tree, which DECISIONS P58 chose so that every measurement checks the merging independently; walking the merged tree instead, or measuring less often, is where the next gain on a symmetric flop is.

How #87 was measured. The release builds of `0190ca3` and of the change each ran a small program, outside the repository, that times what `benches/solve.rs` times without criterion: 5 warm-up iterations, then, on the warm solver, an iteration, OOP's best response to the average strategy after the warm-up, and an exploitability measurement of it, again and again. The two builds ran back to back in 4 rounds of alternating order (old, new, new, old, and so on), with 7 timings of each step a round on `turn_srp` and 4 on `flop_srp`; the table gives the minimum of them all and, in brackets, the median. Another single-threaded solve ran on the machine throughout, with a burst on several threads every 15 to 20 minutes. In every step, each round's minimum of the new build is below each round's minimum of the old. The allocations are counted with a counting allocator in another such program, the same for both builds, as calls to allocate or reallocate. The thread-scaling rows are those of [How the current code would scale on threads](#how-the-current-code-would-scale-on-threads), repeated with both builds.

How #40 was measured. The program of #87, outside the repository, built against `1c5e114` and against the change, with every step run inside a rayon pool of the thread count timed (the build of `1c5e114` runs on one thread whatever the pool), and an untimed iteration in the pool after the warm-up, so that the workspaces of the split are sized before anything is timed. The two builds ran back to back in 4 rounds of alternating order (old, new, new, old, and so on), the old build on one thread and the new one on 1, 2, 4, 8 and 16 threads in each round, with 7 timings of each step a round on `turn_srp` and 4 on `flop_srp`. The machine was otherwise idle, as far as `tasklist` shows. Each cell is the minimum of the timings and, in brackets, their median, and the speed-up is against the old build on one thread in the same run, minimum against minimum and median against median:

| Step | Threads | `turn_srp` | Speed-up | `flop_srp` | Speed-up |
| --- | --- | --- | --- | --- | --- |
| iteration | `1c5e114`, 1 | 0.1445 s (0.1550) | | 1.978 s (2.094) | |
| | 1 | 0.1460 s (0.1584) | 0.99× (0.98×) | 2.008 s (2.090) | 0.99× (1.00×) |
| | 2 | 0.0963 s (0.1071) | 1.50× (1.45×) | 1.025 s (1.083) | 1.93× (1.93×) |
| | 4 | 0.0528 s (0.0557) | 2.74× (2.78×) | 0.552 s (0.586) | 3.58× (3.57×) |
| | 8 | 0.0327 s (0.0390) | 4.42× (3.97×) | 0.340 s (0.370) | 5.82× (5.66×) |
| | 16 | 0.0294 s (0.0351) | 4.92× (4.42×) | 0.237 s (0.271) | 8.34× (7.74×) |
| best response (OOP) | `1c5e114`, 1 | 0.0718 s (0.0786) | | 0.956 s (1.051) | |
| | 1 | 0.0706 s (0.0760) | 1.02× (1.03×) | 0.994 s (1.061) | 0.96× (0.99×) |
| | 2 | 0.0493 s (0.0531) | 1.46× (1.48×) | 0.500 s (0.558) | 1.91× (1.89×) |
| | 4 | 0.0257 s (0.0284) | 2.79× (2.76×) | 0.263 s (0.289) | 3.64× (3.64×) |
| | 8 | 0.0167 s (0.0200) | 4.30× (3.93×) | 0.163 s (0.178) | 5.86× (5.91×) |
| | 16 | 0.0116 s (0.0177) | 6.16× (4.44×) | 0.116 s (0.129) | 8.22× (8.12×) |
| exploitability measurement | `1c5e114`, 1 | 0.2817 s (0.3356) | | 3.627 s (3.720) | |
| | 1 | 0.3083 s (0.3373) | 0.91× (0.99×) | 3.672 s (3.805) | 0.99× (0.98×) |
| | 2 | 0.1812 s (0.1943) | 1.55× (1.73×) | 1.906 s (1.997) | 1.90× (1.86×) |
| | 4 | 0.0969 s (0.1050) | 2.91× (3.20×) | 1.042 s (1.074) | 3.48× (3.46×) |
| | 8 | 0.0601 s (0.0733) | 4.69× (4.58×) | 0.616 s (0.666) | 5.89× (5.58×) |
| | 16 | 0.0523 s (0.0679) | 5.38× (4.94×) | 0.462 s (0.533) | 7.85× (6.98×) |

That is the second of two such runs. In the first, an hour earlier, the new build on one thread came 13% slower than the old on a `flop_srp` iteration (2.127 s against 1.856 s) and 5% on `turn_srp`, in every round; on 16 threads it was 8.15× (7.65×) on a `flop_srp` iteration, 7.95× (8.21×) on a best response and 7.52× (7.18×) on a measurement, against that run's old build. The libraries' code was the same in both runs; only the timing program around them changed, to let it also time outside any pool, and with it the placement of the whole program's code, which fat LTO compiles as one unit. In the second run, and in a third that timed one-thread iterations alone, outside any pool and in a pool of one thread, for three builds alternating, the new build on one thread is within 2% of the old by the minima, as the whole solves above are within 5% the other way. So the 13% was the code's placement, not the walk, whose path on one thread differs from `1c5e114`'s by a subtraction at each row it reads and a test at each chance node.

Against the machine: 8 cores and 16 threads. On 8 threads a `flop_srp` iteration runs 5.8× as fast as on one, 73% of the cores, and on 16, two threads to a core, 8.3×. Against the bound of [independent solvers](#how-the-current-code-would-scale-on-threads), which the same machine gave as 1.75×, 3.19×, 6.27× and 9.6× at 2, 4, 8 and 16 threads on 2026-11-24, and as 1.75×, 3.43×, 6.11× and 6.65× on 2026-11-25 in a noisier hour, the flop is at the bound at 2 and 4 threads, at 93% of it at 8 and at 87% of the higher figure at 16. The turn spot is at 85% of it at 2 and 4 threads, 70% at 8 and 51% at 16: it loses the rest to threads waiting inside its many small chance nodes, as [where the time goes on threads](#where-the-time-goes-on-threads-40) measures.

## Where an iteration spends its time

Measured on 2026-11-24 on the code of `b43ce4e`, in a release build, with a sampling profiler written for the purpose and kept out of the repository: a thread that suspends the solver's thread about once a millisecond, unwinds its stack with `RtlVirtualUnwind`, and afterwards resolves every frame, inline frames included, through `dbghelp` and the PDB. A sample counts towards the innermost frame of our own code that names a category (the sweep, the walk's node kinds by source line, the regret functions), and towards allocation when it is inside the allocator below that frame (`HeapAlloc`, `HeapFree` and their zeroing, all in `ntdll`). Shares are percent of the samples; with 5,000 to 7,400 samples a share is good to about ±1.3 points.

| Share of the time, % | `turn_srp`, iteration | `flop_srp`, iteration | `flop_srp`'s tree with 16 hands a side, iteration | `flop_srp`, exploitability |
| --- | --- | --- | --- | --- |
| terminal evaluation: the showdown sweep | 34.4 | 32.7 | 13.8 | 36.6 |
| terminal evaluation: the fold sweep | 11.9 | 8.8 | 3.2 | 9.7 |
| around it: the gather into a later board's order and the scatter back (`terminal_values`) | 8.2 | 7.4 | 5.8 | 9.5 |
| around it: the walk's terminal, zeroing the values of impossible hands | 2.7 | 3.0 | 1.4 | 3.2 |
| regret matching (the current strategy at every player node) | 7.9 | 9.8 | 7.9 | |
| instantaneous regrets, and the reach as `f32` | 6.2 | 6.5 | 2.3 | |
| regret and strategy-sum updates | 2.5 | 2.6 | 3.7 | |
| the rest of a node's arithmetic: reach products, action values, value sums | 6.3 | 6.5 | 9.4 | 11.3 |
| chance nodes: `rules_out` per hand and outcome, and the reach vectors after each card | 2.8 | 7.6 | 3.1 | 11.9 |
| allocation and freeing | 16.6 | 14.3 | 46.5 | 14.8 |
| everything else: trait calls, dispatch, the tree's shape check before each walk | 0.6 | 0.9 | 3.1 | 3.0 |
| samples | 4,848 (40 iterations) | 7,398 (5) | 4,993 (20) | 6,260 (2) |

What the columns show:

- **Terminal evaluation leads at realistic hand counts**: the sweeps are 46% of a turn iteration and 41% of a flop iteration, and 57% and 52% with the gather, the scatter and the walk's terminal around them, before the allocations those make. The showdown sweep alone is a third of the time, and within it `ReachSum::add`, which adds each opponent hand's reach into the per-card sums, is 13–16% of all samples: two dependent read-modify-writes per hand, done twice, once for the total and once in strength order.
- **Allocation is about a sixth of the time at 300 hands, and half at 16.** Every node of every walk allocates its vectors: the strategy, the reach of each action, the values, the instantaneous regrets, and at a chance node three vectors per card; `terminal_values` allocates two more on every board but the spot's. A counting allocator counts 147,000 allocations and frees per `turn_srp` iteration (374 MB asked for) and 1.79 million per `flop_srp` iteration (4.2 GB), and 2.47 million for one `flop_srp` exploitability measurement. An allocation and a free cost 70–90 ns here, and a zeroed block of 2.5–10 KB 180–350 ns. The cost per allocation does not grow with the hands, which is why its share falls from 46% to 14% between 16 and 300 hands. It does not dwarf everything else at realistic hand counts; the sweeps do more.
- **Chance nodes are cheap on the turn and not on the flop**: 7.6% of a flop iteration and 12% of its exploitability pass, nearly all of it `rules_out`, called once per hand and card for both players at every chance node.
- **The exploitability measurement** costs as much as 1.8 iterations (`flop_srp`: 0.15 s for the average strategy and 4.68 s for the measurement, against 2.69 s an iteration; `turn_srp` 1.7), so at the default of one measurement every 10 iterations, measuring is 15% of a solve's time.

### What cheap changes would buy, measured and left out

Each was tried in a throwaway copy of the code, timed against the unchanged code in alternating runs, and not kept.

- **A faster allocator.** With a global allocator that keeps freed blocks in per-size lists, uncontended, a `turn_srp` iteration took 0.150–0.157 s against 0.167–0.172 s (minima of 20 iterations, in five alternations), 7–11% less pair by pair, and 6–17% by the medians; a `flop_srp` iteration took 10–23% less, in noisier runs. That is about what removing the per-node allocations would buy single-threaded, since the zeroing stays; the strategies came out bit for bit the same.
- **Sizing the instantaneous regrets.** `own_node` builds them with `flat_map(..).collect()`, which cannot know the length and grows the vector by doubling at every node of the traverser. Writing them into a `vec![0.0; len]` instead, a one-line change in `pk_cfr::vector`, took a `turn_srp` iteration from 0.164–0.168 s to 0.155–0.158 s (minima of 20 iterations, in four alternations), 4–8% less pair by pair, bit for bit the same.

### How the current code would scale on threads

Independent solvers of `turn_srp`, one per thread, each running 20 iterations, give the most that threads over chance branches could reach with the code as it is:

| Threads | 1 | 2 | 4 | 8 | 16 |
| --- | --- | --- | --- | --- | --- |
| seconds per iteration, per thread | 0.184 | 0.209 | 0.228 | 0.259 | 0.386 |
| throughput against one thread | 1.0× | 1.8× | 3.2× | 5.7× | 7.6× |

The same test with the showdown sweep alone, which allocates nothing, slows each thread by about 13% at 8 threads, against 40% for the solver, so most of the solver's loss is not the cores' clock but what they share: the allocator, which every node of every walk calls, and the memory traffic of the buffers it hands out.

Repeated for #87, which takes the allocator out of the walks, with the builds before and after it alternating in 4 rounds, each solver running 20 iterations from the start. Another single-threaded solve ran on the machine throughout, so one core was taken, and the times are higher than above. Medians of the rounds, with the range of the throughput:

| Threads | 1 | 2 | 4 | 8 | 16 |
| --- | --- | --- | --- | --- | --- |
| seconds per iteration, per thread, before #87 | 0.225 | 0.269 | 0.296 | 0.305 | 0.448 |
| throughput against one thread, before | 1.0× | 1.7× (1.6–1.7) | 3.0× (2.9–3.1) | 5.8× (5.7–6.0) | 8.1× (7.1–8.8) |
| seconds per iteration, per thread, after #87 | 0.163 | 0.196 | 0.198 | 0.212 | 0.298 |
| throughput against one thread, after | 1.0× | 1.7× (1.6–1.7) | 3.3× (3.1–3.5) | 6.2× (6.0–6.4) | 8.7× (8.3–8.9) |

At 8 threads a solver now slows by 30% against 36% before, and the 8 do 37.8 iterations a second against 26.2, 44% more. So the allocator was a brake on threads, but not the main one. What the solvers still share is most likely the rest of the memory traffic: each streams its 92 MB of regrets and strategy sums every iteration, through 16 MB of L3 that all eight share.

Repeated twice for #40, on its code, whose walk outside a pool is that of #87, with the machine otherwise idle as far as `tasklist` shows, each solver running 20 iterations from the warm-up. One run each, so the spread is the two runs':

| Threads | 1 | 2 | 4 | 8 | 16 |
| --- | --- | --- | --- | --- | --- |
| seconds per iteration, per thread, 2026-11-24 | 0.164 | 0.188 | 0.206 | 0.208 | 0.259 |
| throughput against one thread | 1.0× | 1.75× | 3.19× | 6.27× | 9.6× |
| seconds per iteration, per thread, 2026-11-25 | 0.166 | 0.190 | 0.192 | 0.215 | 0.303 |
| throughput against one thread | 1.0× | 1.75× | 3.43× | 6.11× | 6.65× |

### Where the time goes on threads (#40)

Measured on 2026-11-25 with the code of #40, by a copy of it with counters added to the split walk, kept out of the repository: per iteration, the wall time, the wall time spent inside split chance nodes (the regions, from the fork of the first child to the return of the last), and the time spent walking the children, summed over the threads. Averages of 10 iterations of `turn_srp` and 3 of `flop_srp`, after 5 of warm-up and one in the pool, in one run.

| Spot, threads | Iteration | Outside the regions | Children a walk, and each one's time | Busy share of the threads inside the regions |
| --- | --- | --- | --- | --- |
| `turn_srp`, 2 | 79.8 ms | 0.7 ms | 720 (15 chance nodes of 48), 108 µs | 97.8% |
| `turn_srp`, 4 | 45.1 ms | 0.8 ms | 720, 114 µs | 92.9% |
| `turn_srp`, 8 | 34.4 ms | 0.9 ms | 720, 148 µs | 79.6% |
| `turn_srp`, 16 | 31.6 ms | 0.8 ms | 720, 170 µs | 49.8% |
| `flop_srp`, 2 | 1.135 s | 0.3 ms | 147 (3 chance nodes of 49), 7.63 ms | 98.8% |
| `flop_srp`, 8 | 0.379 s | 0.4 ms | 147, 9.58 ms | 92.9% |
| `flop_srp`, 16 | 0.258 s | 0.3 ms | 147, 11.29 ms | 80.6% |

What it shows:

- **Nothing outside the split chance nodes costs anything**: under 1 ms an iteration, the betting above the first card.
- **The turn spot loses half its threads at 16 to waiting inside the chance nodes.** Each of its 30 regions an iteration holds 48 children of 110–170 µs, 3 a thread at 16 threads, so the time the pool's threads take to wake and take their first child, and the region's last children, are a large part of each region. The flop's regions hold 49 children of 8–11 ms, and lose a fifth at 16 threads to the last round, 49 children being a little over 3 rounds of 16.
- **A child takes longer on more threads**: on the flop 26% longer at 8 threads than at 2 and 48% at 16, where two threads share each core, and on the turn 38% and 58%. That is what the threads share, the cores and the memory traffic, as the independent solvers above lose 10% at 8 and 38% at 16 against 2 (repeated below).
- **The shape check before each walk of a measurement** costs 21 ms a `flop_srp` measurement and 1.5 ms a `turn_srp` one: 0.5% of a measurement on one thread, and 4.8% and 2.6% on 16, under 1% of a solve, so it stays.

Splitting the river chance nodes inside the flop's turn subtrees as well, so that idle threads take rivers from the last turn subtrees, was tried in that copy, with a workspace per thread for the rivers, and timed against the first chance node alone in 3 alternating rounds of 4 iterations: 0.313 s (median 0.323) an iteration on 8 threads against 0.320 s (0.329), and 0.238 s (0.253) on 16 against 0.234 s (0.247). That is nothing beyond the noise, so the walk splits the first chance node on each line only (DECISIONS P51). What would help the turn spots is a split above their chance nodes, so that the 720 children of a walk share one region; that splits player nodes, which #40 leaves out.

### Merging suit-isomorphic branches

Counted with `pk_core::isomorphism` for ranges written as hand classes, which every relabelling of the suits leaves alone: the subtrees left after merging the cards that a symmetry of the board makes equivalent. An iteration's time is close to proportional to the river subtrees, which hold all but a few hundred of the terminals.

| Board | Turn subtrees left | River subtrees left |
| --- | --- | --- |
| `flop_srp`, Qs8s3d (two-tone) | 36 of 49 | 1,429 of 2,352 (61%) |
| Ks7d2c (rainbow, unpaired) | 49 of 49 | 2,352 of 2,352 (100%) |
| 7s7h2c (rainbow, paired) | 37 of 49 | 1,476 of 2,352 (63%) |
| Ks7s2s (monotone) | 23 of 49 | 675 of 2,352 (29%) |
| `turn_srp`, Qs8s3d 2d | | 35 of 48 (73%) |
| a turn of four suits, such as Qs8s3d 2h | | 48 of 48 (100%) |
| every flop, each once | | 71% on average: 29% on the 5% of flops that are monotone, 61% on the 55% that are two-tone, 92% on the 40% of three suits |

Measured, with #39 (the log of changes above): on one thread an iteration takes what the counts say. `flop_srp` 1.64× as fast, against 1/0.61 = 1.65×; `monotone_pot`, on Qs 8s 3s, 3.50× against 1/0.287 = 3.48×; `paired_raise`, on 9s 9h 5d, 1.64× against 1.59× (its merged tree has 62.8% of the full one's nodes); `two_tone_raked`, on Jh Th 4c, 1.73× by the medians and 1.99× by the minima, against 1.65×, a noisier spot; and `turn_srp` 1.39× against 1/0.73 = 1.37×. The merged trees have 60.8% (`flop_srp`, 116,730 of 191,844 nodes), 28.8% (`monotone_pot`, 55,305) and 73.0% (`turn_srp`, 11,910 of 16,317) of the full trees' nodes. On 16 threads the two-tone and paired flops gain as much as on one, 1.58× to 1.67×, and two spots gain less: `monotone_pot` 3.03×, 87% of what the counts give, and `turn_srp` 1.24×, 90%. Threads share out the children of the first chance node on each line, and merging leaves fewer and unequal ones: on `monotone_pot` 23 turn classes for 16 threads, 13 of them with 35 river classes below and 10 with 22, where the full tree had 49 alike; on `turn_srp` 35 river classes instead of 48 children, each smaller, where the threads already waited half the time ([where the time goes on threads](#where-the-time-goes-on-threads-40)). Memory falls with the merged rows only, since the profiles of a measurement stay on the full tree: see [Memory](#memory). These timings are of the merged walk before DECISIONS P63, which keeps the hands a node's stabilizer maps onto one another alike bit for bit and adds 3.8% and 4.4% to an iteration of `flop_srp` and `monotone_pot` on one thread, and nothing measurable on 16 (the log of changes).

### What it says about the order of the planned optimizations

The plan is (1) merging suit-isomorphic chance branches, (2) threads across chance branches, (3) 16-bit storage. Each candidate, with what it addresses:

| Candidate | What it addresses | What it should buy | How hard |
| --- | --- | --- | --- |
| Threads across chance branches (#40, planned second; done, see the log of changes) | all of an iteration and of a measurement | at most 6.2× on 8 threads by the bound above, measured after #87 took the allocations out (5.7× while every node allocated); it bought 5.8× on 8 threads and 8.3× on 16 on a `flop_srp` iteration, 4.4× and 4.9× on `turn_srp` | medium: the rows of a subtree are contiguous, so a chance node's children can walk on disjoint slices and be summed in outcome order, bit for bit; it changes `pk_cfr` |
| Suit isomorphism (#39, planned first; done, see the log of changes) | the merged river subtrees, in time and in memory alike | 39% on `flop_srp`, 27% on `turn_srp`, 29% averaged over flops, nothing on an unpaired rainbow flop or a four-suit turn; it bought 1.64× on a `flop_srp` iteration and 3.50× on `monotone_pot` on one thread (1.66× and 3.03× on 16), and 16% and 31% of the solve's peak memory, the profiles of a measurement staying on the full tree | the hardest of these: weighted chance outcomes, values permuted back for the merged cards, and every read-out below a merged card mapped through the permutation; done instead by iterating on a merged game and expanding its strategy onto the full tree for every measurement and the solution, so that no read-out changed; it changes `pk_cfr` and the game |
| Per-node allocation (done in #87, see the log of changes) | 14–17% of an iteration at 300 hands, 46% at 16, and the sharing that slows threads | about 10% single-threaded, measured above, and more under threads | easy to medium: a stack of buffers by depth in the walks of `pk_cfr::vector` and `pk_cfr::vector_best_response`, and scratch for `terminal_values`; bit for bit the same |
| Faster sweeps (not planned) | the showdown and fold sweeps, 41–46% | perhaps 15–20% if the showdown sweep were made twice as fast: one pass over the opponent's hands instead of two, and the per-card sums kept without the dependent stores | medium: subtle code, but every sweep is already held to an O(n²) oracle |
| The gather and the scatter (not planned; their allocations removed in #87) | 8%, and 3–4% more in their allocations | most of the 11–12% | medium: evaluate on the spot's hand lists with the dead hands' reach at zero, or at least reuse the two buffers |
| `rules_out` (done in #87) | with the vectors made after each card, 3% of a turn iteration, 7.6% of a flop iteration and 12% of a flop measurement | most of that | easy: a list per card of the hands it rules out, which needs a method on `PublicGame` |
| The instantaneous-regret buffer (done in #87) | the doubling `collect` in `own_node` | 4–8%, measured above | trivial, one line in `pk_cfr::vector` |
| Fewer copies at a measurement (#41, done first; see the log of changes) | memory: the last profile (215 MB on `flop_srp`) and the best response's pure strategy (115 MB), 31% of the 1.05 GB peak | 330 MB on `flop_srp`, more than 16-bit storage saves; it took the merged `flop_srp`'s peak heap from 877 MB to 548 MB on 16 threads, with the game moved into the solution instead of copied | easy: drop the last profile before measuring, and compute best-response values without building the strategy; no change to the numbers |
| 16-bit storage (#41, planned third; done as an option, off by default, see [16-bit storage](#16-bit-storage-41)) | memory: the regrets and sums, 418 MB of the 1.05 GB peak (40%) | 209 MB (20%); no speed, and some cost in regret matching and the updates; it halved the merged `flop_srp`'s 254 MB, taking the peak heap from 548 MB to 421 MB | medium, and it changes the numbers, so every exploitability check must be redone |
| Measuring less often (not planned) | 15% of a solve's time at a measurement every 10 iterations | most of that | trivial, an option's default, but it decides when solves stop |

So the planned order is not what the measurements favour:

1. **Per-node allocation first**, with the two smaller fixes beside it (the instantaneous-regret buffer and the `rules_out` lists): together about a fifth to a quarter of an iteration, bit for bit the same results, the cheapest work on the list, and the thing most likely to stop threads from scaling. Done in #87: a fifth to a quarter less time an iteration, bit for bit the same, as the log of changes records.
2. **Threads next**: the largest gain by far, and independent of the board. Done in #40: a `flop_srp` solve to 0.3% of the pot in 35 s on 16 threads instead of 197 s on one, every result bit for bit the same.
3. **Isomorphism third**: about 29% less time and memory on an average flop, but nothing on the 31% of flops that are rainbow and unpaired, and the most work. Done in #39: an iteration takes what the counts say on one thread, `flop_srp`'s 1.64× as fast and `monotone_pot`'s 3.50×, a `flop_srp` solve to 0.3% on 16 threads takes 16.2 s instead of 21.1 s, and a measurement, which stays on the full tree, now costs 5 to 10 iterations on 16 threads.
4. **For memory, the copies before the precision**: holding one profile and no best-response strategy saves more than 16-bit storage does, at no cost to the numbers. 16-bit storage after that, if a tree that matters still does not fit. Done in #41, in that order: the copies took the peak heap of a merged `flop_srp` solve on 16 threads from 877 MB to 548 MB, every number bit for bit the same, and 16-bit storage, an option off by default, takes it to 421 MB, at the cost in exploitability that [16-bit storage](#16-bit-storage-41) measures.

## Memory

The estimate of [`pk_postflop::memory`](../crates/postflop/src/memory.rs) against what a solve takes. The heap columns come from `tests/memory_estimate.rs`, which solves each spot under a counting allocator with the solve capped as shown, measuring every 10 iterations, once in a test build (with debug assertions, so with the invariant check the solve then makes, which the estimate counts) and once in a release build (`cargo test --release`). Each cell is the estimate, what was measured, and their ratio. The resident columns further down come from the example `solve_spot` in a release build, reading the process's peak working set from Windows.

| Spot | Solve | Heap, test build | Heap, release build |
| --- | --- | --- | --- |
| `deep_high_spr` (river) | 25 iterations | 718 kB, 710 kB: 1.010 | 703 kB, 695 kB: 1.010 |
| `turn_small` | 25 iterations | 1.030 MB, 1.021 MB: 1.008 | 921 kB, 914 kB: 1.008 |
| `turn_small` | 10 iterations, one measurement | 896 kB, 888 kB: 1.009 | 788 kB, 780 kB: 1.009 |
| `turn_small` | to 0.3% of the pot | 896 kB, 888 kB: 1.009 | 837 kB, 829 kB: 1.009 |
| `turn_srp` | 12 iterations | 92.2 MB, 91.9 MB: 1.004 | 92.2 MB, 91.9 MB: 1.004 |
| `flop_small` | 12 iterations | 52.0 MB, 51.8 MB: 1.004 | 45.4 MB, 45.2 MB: 1.004 |
| `flop_srp` | 12 iterations (slow test) | 1.047 GB, 1.043 GB: 1.004 | 1.047 GB, 1.043 GB: 1.004 |

Measured on the code of #87, which keeps the CFR walk's working memory from the first iteration to the end of the solve (DECISIONS P48). Without its margin of 1/256 and 4 KiB, the largest phase of the estimate is within 0.1% of the measured peak on every spot, and it is never below. Before #87 it was 2.5% above on `deep_high_spr` in a release build, where it bounded the walks' buffers down the costliest line; it now counts them as they are kept, a frame for each depth of the tree. The test fails an estimate below the measured peak, or more than 5% above it.

Those solves run on one thread, and #40 left every figure of that table as it was, measured again on its code on 2026-11-25. On several threads, measured on the same day with the same spots and caps:

| Spot | Solve | Threads | Heap, test build | Heap, release build |
| --- | --- | --- | --- | --- |
| `turn_small` | 25 iterations | 2 | 1.228 MB, 1.210 MB: 1.015 | 1.145 MB, 1.074 MB: 1.066 |
| `turn_small` | 25 iterations | 4 | 1.240 MB, 1.215 MB: 1.020 | 1.157 MB, 1.114 MB: 1.038 |
| `turn_small` | 25 iterations | 16 | 1.314 MB, 1.292 MB: 1.018 | 1.231 MB, 1.190 MB: 1.034 |
| `flop_small` | 12 iterations | 2, 4, 16 | 52.2 MB, 51.9–52.0 MB: 1.004–1.005 | 45.6–45.7 MB, 45.4–45.5 MB: 1.004–1.006 |
| `turn_srp` | 12 iterations | 16 | 98.5 MB, 98.0 MB: 1.005 | 98.5 MB, 98.0 MB: 1.005 |
| `deep_high_spr` (river) | 25 iterations | 16, which it does not use | 718 kB, 710 kB: 1.010 | 703 kB, 695 kB: 1.010 |
| `flop_srp` | 12 iterations (slow test) | 16 | | 1.055 GB, 1.051 GB: 1.004 |

What the solve holds on several threads is the same for every count but the pool's few kilobytes a thread: a workspace for each outcome of the split chance nodes, for the CFR walk throughout and for a measurement walk while it runs, and every outcome's values at the split. On `flop_srp` that is 8.14 MB (0.78%) more than on one thread, measured, and on `turn_srp` 6.17 MB (6.7%): a workspace for its river betting, with two sizes, a raise and all-in, is about as large as one for the flop's turn and river, while the whole solve is a tenth of the flop's. The estimate is never below the measured peak; how far above it is depends on how the pool's threads shared out their jobs and on whether an earlier pool's threads were still freeing their memory, and matters only on the smallest spots, where the pool's allowance of 12 KiB and 6 KiB a thread is a share of the whole: 6.6% above on `turn_small`, a spot of 1 MB, on 2 threads. The test on several threads fails an estimate below the peak, or more than 5%, 16 KiB a thread and 64 KiB above it (DECISIONS P55): the 64 KiB for an earlier pool's threads freeing their memory during the measurement, which is the likeliest reading of `turn_small` on 2 threads in the release build: the estimate was 70.8 kB above the peak there, against 42.8 kB on 4 threads and 40.8 kB on 16, in a solve measured right after one on 16 threads. That reading was right, and the 64 KiB not always enough; since #106 the test leaves an earlier pool's freeing out of what it counts (below).

Measured again on the code of #39 on 2026-11-25, the solve merging where it can: on `turn_srp` and `flop_srp`, and on the spots of `tests/data` written for the merging; every other spot above solves and is estimated as before. The merged solver stores the merged tree's rows, beside the full game and the merged game, and measures on the full tree, so the profiles of a measurement are what they were:

| Spot | Solve | Threads | Heap, test build | Heap, release build |
| --- | --- | --- | --- | --- |
| `turn_srp` | 12 iterations | 1 | 82.4 MB, 82.1 MB: 1.004 | 82.4 MB, 82.1 MB: 1.004 |
| `turn_srp` | 12 iterations | 16 | 87.5 MB, 87.0 MB: 1.005 | 87.5 MB, 87.1 MB: 1.005 |
| `turn_srp`, merging off | 12 iterations | 1 | 92.2 MB, 91.9 MB: 1.004 | 92.2 MB, 91.9 MB: 1.004 |
| `flop_srp` | 12 iterations (slow test) | 1 | | 874.0 MB, 870.6 MB: 1.004 |
| `flop_srp` | 12 iterations (slow test) | 16 | | 880.7 MB, 877.2 MB: 1.004 |
| `flop_monotone` | 12 iterations | 1 | 16.54 MB, 16.47 MB: 1.004 | 14.80 MB, 14.74 MB: 1.004 |
| `flop_monotone` | 12 iterations | 2, 16 | 16.71–16.79 MB, 16.63–16.72 MB: 1.004–1.005 | 14.97–15.06 MB, 14.90–14.99 MB: 1.004–1.005 |
| `flop_two_tone` | 12 iterations | 1 | 19.66 MB, 19.58 MB: 1.004 | 17.92 MB, 17.85 MB: 1.004 |
| `turn_four_flush` | 25 iterations | 1 | 1.273 MB, 1.263 MB: 1.008 | 1.164 MB, 1.155 MB: 1.007 |
| `turn_four_flush` | 25 iterations | 2, 16 | 1.44–1.53 MB, 1.39–1.51 MB: 1.010–1.039 | 1.44–1.52 MB, 1.36–1.49 MB: 1.023–1.053 |

On one thread the largest phase of the estimate is within a kilobyte of the measured peak on the merging's spots, and equal to it on `turn_srp`, merged or not; `turn_srp` with merging off holds the 91.86 MB it held before #39. `flop_srp`'s peak heap falls from 1,042.5 MB to 870.6 MB on one thread and from 1,050.7 MB to 877.2 MB on 16, 16% less: its regrets and strategy sums from 418 MB to 254 MB, its bookkeeping from 40 MB to 23 MB, against 8.4 MB for the merged game, its classes of alike hands (DECISIONS P63) included. The figures are with those classes, which add about 1 MB to `flop_srp`, nearly all of it a byte more in each merged node's record, which rounds it from 40 bytes to 48. Its two profiles, 430 MB, and the best response, 118 MB, are as before, and are now 63% of the peak.

| Spot | Solve, release build | Estimate, total | Peak resident memory |
| --- | --- | --- | --- |
| `toy_polarized` | to 0.3% | 16.8 MB, nearly all of it the allowance for the process | 4.7–5.1 MB |
| `turn_srp` | 25 iterations | 116.0 MB | 101.8 MB |
| `flop_srp` | 25 iterations | 1.15 GB | 1.08 GB |
| `flop_srp` | to 0.3%: 80 iterations, 268 s before #87 and 207 s after it, not side by side and with another solve running | 1.15 GB | 1.08 GB |
| `flop_srp` | to 0.3%, #40: 80 iterations, 206.2 s on `1c5e114`, 196.6 s on one thread and 35.5 s on 16, back to back | 1.15 GB on one thread, 1.16 GB on 16 | 1.08 GB on `1c5e114` and on one thread, 1.10 GB on 16 |
| `flop_srp` | to 0.3% on 16 threads, #39: 80 iterations, 21.1 s on `c1e173a` and 16.2 s merged, two runs each in alternating order | 1.16 GB on `c1e173a`, 969 MB merged | 1.10 GB on `c1e173a`, 921 to 924 MB merged |
| `monotone_pot` | to 0.3% on 16 threads, #39: 90 iterations, 32.3 s on `c1e173a` and 17.6 s merged, two runs each in alternating order | 1.62 GB on `c1e173a`, 1.12 GB merged | 1.55 GB on `c1e173a`, 1.07 GB merged |

The total adds to the heap an allowance for the allocator (32 bytes an allocation and 1/16 of the bytes) and 16 MiB for the process; it came 6% and 14% above the peak resident memory, which is the right side to err on. The figures are those of #87, which keeps the CFR walk's working memory through the solve: on these spots it moved the estimate by 0.25 MB at most and the peak resident memory by 0.2 MB, and `toy_polarized`'s peak stayed at 4.8 MB.

Where the flop spot's peak goes, while it measures exploitability: regrets and strategy sums 418 MB, two average-strategy profiles 430 MB, a best response 115 MB, the solver's bookkeeping 40 MB, the hands on its 1,226 boards 26 MB, the public tree 13 MB. Only the first is what the solve has to hold; the profiles and the best response are the "fewer copies" row above.

Measured again on the code of #41 on 2026-11-25, which holds one profile, no best-response strategy and no copy of the game (DECISIONS P64), and with 16-bit storage (P65), by `tests/memory_estimate.rs` with the spots and caps above, on one thread unless the row says otherwise, in a test build and in a release build, which give the same figures; those of `monotone_pot`, and of `turn_srp` on 16 threads with 16-bit storage, are from a program outside the repository with the test's counting allocator, solving as the test does:

| Spot | Solve | Threads | Before #41, measured | `f32` storage: estimate, measured, ratio | 16-bit storage: estimate, measured, ratio |
| --- | --- | --- | --- | --- | --- |
| `deep_high_spr` (river) | 25 iterations | 1 | 710 kB, 695 kB release | 537.9 kB, 531.7 kB: 1.012 | 433.5 kB, 427.7 kB: 1.013 |
| `turn_small` | 25 iterations | 1 | 1.021 MB, 914 kB release | 601.0 kB, 594.2 kB: 1.011 | 542.5 kB, 536.0 kB: 1.012 |
| `turn_small` | 25 iterations | 2, 4, 16 | 1.07–1.29 MB | 909–995 kB, 804–955 kB: 1.034–1.131 | 850 kB, 746 kB: 1.140 (2); 937 kB, 906 kB: 1.034 (16) |
| `flop_small` | 12 iterations | 1 | 51.8 MB, 45.2 MB release | 29.61 MB, 29.49 MB: 1.004 | 27.27 MB, 27.16 MB: 1.004 |
| `flop_small` | 12 iterations | 2, 4, 16 | 51.9–52.0 MB, 45.4–45.5 MB release | 29.82–29.91 MB, 29.61–29.76 MB: 1.005–1.007 | 27.48–27.56 MB, 27.28–27.44 MB: 1.005–1.007 |
| `turn_srp` | 12 iterations | 1 | 82.1 MB | 52.68 MB, 52.47 MB: 1.004 | 38.94 MB, 38.78 MB: 1.004 |
| `turn_srp` | 12 iterations | 16 | 87.1 MB | 57.69 MB, 57.41 MB: 1.005 | 43.95 MB, 43.75 MB: 1.005 |
| `turn_srp`, merging off | 12 iterations | 1 | 91.9 MB | 62.46 MB, 62.21 MB: 1.004 | |
| `flop_monotone` | 12 iterations | 1 | 16.47 MB, 14.74 MB release | 8.842 MB, 8.804 MB: 1.004 | 8.482 MB, 8.445 MB: 1.004 |
| `flop_monotone` | 12 iterations | 2, 16 | 16.63–16.72 MB, 14.90–14.99 MB release | 9.18–9.26 MB, 9.07–9.20 MB: 1.007–1.011 | 8.82–8.90 MB, 8.74–8.80 MB: 1.009–1.014 |
| `flop_two_tone` | 12 iterations | 1 | 19.58 MB, 17.85 MB release | 11.68 MB, 11.63 MB: 1.004 | |
| `turn_four_flush` | 25 iterations | 1 | 1.263 MB, 1.155 MB release | 737.0 kB, 729.7 kB: 1.010 | 674.3 kB, 667.2 kB: 1.011 |
| `turn_four_flush` | 25 iterations | 2, 16 | 1.36–1.51 MB | 1.078–1.164 MB, 0.972–1.132 MB: 1.028–1.109 | |
| `flop_srp` (slow test) | 12 iterations | 1 | 870.6 MB | 543.0 MB, 540.9 MB: 1.004 | 415.8 MB, 414.2 MB: 1.004 |
| `flop_srp` (slow test) | 12 iterations | 16 | 877.2 MB | 549.7 MB, 547.5 MB: 1.004 | 422.5 MB, 420.7 MB: 1.004 |
| `monotone_pot` | 12 iterations | 1 | 1,011.5 MB | 547.5 MB, 545.3 MB: 1.004 | 460.8 MB, 459.0 MB: 1.004 |
| `monotone_pot` | 12 iterations | 16 | 1,019.0 MB | 555.0 MB, 552.8 MB: 1.004 | 468.3 MB, 466.4 MB: 1.004 |

The "before" column is the tables above, and for `monotone_pot` the program of the last two rows built against `404cad9`. Since the finish is no longer the peak, a test build and a release build now measure the same peak, to the byte, on every spot above: the invariant check that only a test build makes comes at the finish. On several threads the figures move from run to run, as the pool's threads share out their jobs differently (DECISIONS P55); the highest ratio, 1.140 on `turn_small` on 2 threads, is within that test's bound of 5%, 16 KiB a thread and 64 KiB.

Measured again on 2026-12-24 for #106, which changes what the test counts and nothing in the solve. Most of that movement was the count's. A pool's threads go on after the pool is dropped, each giving back about 4.4 kB, and crossbeam's epochs give back what they kept of ended threads on whichever thread next collects them; counted in the whole process, what an earlier pool gave back during the next solve made it look smaller, by up to 141 kB: `turn_small` on 2 threads measured anywhere from 735,972 to 876,596 bytes by what had run before it, and the test failed by chance, on CI and here. The test now counts the blocks taken while the solve runs by the thread that calls it and by the threads that take their first block meanwhile, its pool's, and leaves out the giving back of blocks taken before it or by other threads. Counted so, every figure below was the same to the byte in 7 runs of the test file, in a test build, and in a release build:

| Spot | Solve | Threads | `f32` storage: estimate, measured, ratio | 16-bit storage: estimate, measured, ratio |
| --- | --- | --- | --- | --- |
| `turn_small` | 25 iterations | 2, 4, 16 | 908.8 kB, 873.9 kB: 1.040; 921.1 kB, 887.9 kB: 1.037; 995.1 kB, 972.7 kB: 1.023 | 850.3 kB, 815.7 kB: 1.042 (2); 936.7 kB, 914.5 kB: 1.024 (16) |
| `flop_small` | 12 iterations | 2, 4, 16 | 29.82–29.91 MB, 29.68–29.78 MB: 1.004–1.005 | 27.48–27.56 MB, 27.35–27.45 MB: 1.004–1.005 |
| `turn_srp` | 12 iterations | 16 | 57.69 MB, 57.43 MB: 1.004 | |
| `flop_monotone` | 12 iterations | 2, 16 | 9.18–9.26 MB, 9.11–9.21 MB: 1.006–1.007 | 8.82–8.90 MB, 8.75–8.85 MB: 1.006–1.008 |
| `turn_four_flush` | 25 iterations | 2, 16 | 1.078–1.164 MB, 1.042–1.141 MB: 1.021–1.034 | |

The estimate is never below the peak and at most 4.2% above it, within the test's bound, which is as it was. Counted so, a pool takes about 7.06 kB a thread on this machine, more than the 6 KiB a thread the estimate allows (`POOL_THREAD_BYTES`); the estimate's margins cover the difference on these spots at the thread counts the tests use, up to 16.

Measured on 2026-12-26 for #115 on Linux (4 cores, in a cloud session, so the pools of 32 and 64 threads interleave), with the same count, as the growth of `turn_small`'s measured peak (25 iterations) with the thread count, since the solve holds the same on every count but its pool's threads:

| Threads | 2 | 4 | 8 | 16 | 32 | 64 |
| --- | --- | --- | --- | --- | --- | --- |
| measured peak | 873,900–876,612 | 887,980 | 916,268 | 974,028 | 1,088,268–1,091,524 | 1,316,748–1,317,836 |
| estimate at 6 KiB a thread | 908,764 | 921,100 | 945,772 | 995,116 | 1,093,804 | 1,291,180 |
| estimate at 8 KiB a thread | 912,876 | 929,324 | 962,220 | 1,028,012 | 1,159,596 | 1,422,764 |

From 32 to 64 threads the peak grows by 7.14 kB a thread, and from 2 to 64 by 7.10 kB, so a pool's thread takes about 7.1 kB on Linux, as about 7.06 kB on Windows. At 6 KiB a thread the estimate was about 26 kB below the peak on 64 threads (25.6–26.7 kB across runs), about 2%. The allowance is now 8 KiB a thread (`POOL_THREAD_BYTES`, DECISIONS P55), about 1 kB a thread over both, and the test holds the estimate on 32 and 64 threads as well: it is 6.5% and 8.0% above the peak there, within the bound of 5%, 16 KiB a thread and 64 KiB. The figure is not yet measured on Windows at 64 threads.

Every figure of the first part is the solve of before #41 without its second profile, its best response's strategy and its copy of the game: `flop_small`'s peak in a test build falls from 51.8 MB to 29.5 MB, and `flop_srp`'s on 16 threads from 877.3 MB to 547.5 MB, where the regrets and strategy sums, 254 MB, are now 46% of it and the one profile, 215 MB, 39%. With 16-bit storage the regrets and strategy sums are half as large, and the rows 8 bytes larger: `flop_srp`'s peak falls to 420.8 MB, `turn_srp`'s to 43.8 MB and `monotone_pot`'s to 466.4 MB. The estimate is never below the measured peak, and on one thread at most 1.4% above it, on the smallest spot; on several threads within the bounds of DECISIONS P55. The finish, which held the solver, the profiles and a copy of the game, now holds the game, the profile and the pool, and is the peak on no spot.

## 16-bit storage (#41)

`SolveOptions::compressed_storage`, off by default, stores the regrets as `i16` codes and the strategy sums as `u16` codes, each node's slice with one `f32` scale, rounded with a Weyl sequence of offsets (`pk_cfr::compressed`; DECISIONS P65, P66). What it costs and saves, measured on 2026-11-25 on the code of #41, against `f32` storage on the same code. On these measurements the user decided at the M4 gate to leave it off by default (DECISIONS D23).

### Exploitability

Each spot solved as by default, DCFR(1.5, 0, 2), merged where the spot merges, on 16 threads (which every thread count gives): the iteration at which the default solve, measuring every 10 iterations, first reaches 0.3% of the pot, then the exploitability of the average strategy after each count, in percent of the pot, and each player's value at the last count. The program, outside the repository, calls `solve` for the first column and runs the solver as `solve` does, measuring with `exploitability` on the full tree, for the others.

| Spot | Storage | To 0.3% | 100 | 200 | 500 | 1,000 | 2,000 | 5,000 | 10,000 | 20,000 | Values at the last count, OOP and IP, % of the pot |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `deep_high_spr` | f32 | 350 | 1.175 | 0.501 | 0.161 | 0.0533 | 0.0217 | 0.00387 | 0.00122 | 0.000345 | 51.99680, 40.78933 |
|  | 16-bit | 320 | 1.499 | 0.654 | 0.132 | 0.0556 | 0.0170 | 0.00542 | 0.00297 | 0.00305 | -0.000107, +0.000047 from f32 |
| `four_flush` | f32 | 50 | 0.0808 | 0.0312 | 0.00550 | 0.00182 | 0.000478 | 0.000107 | 0.000047 | 0.000019 | 39.24369, 60.75631 |
|  | 16-bit | 50 | 0.0807 | 0.0312 | 0.00547 | 0.00188 | 0.000443 | 0.000364 | 0.000539 | 0.000306 | -0.000000, -0.000000 from f32 |
| `wet_oop_polarized` | f32 | 40 | 0.0788 | 0.0248 | 0.00545 | 0.00170 | 0.000508 | 0.000117 | 0.000071 | 0.000026 | 81.09074, 12.79354 |
|  | 16-bit | 40 | 0.0786 | 0.0247 | 0.00545 | 0.00173 | 0.000484 | 0.000115 | 0.000093 | 0.000195 | +0.000008, +0.000000 from f32 |
| `turn_small` | f32 | 60 | 0.112 | 0.0244 | 0.00418 | 0.00117 | 0.000352 | 0.000096 | 0.000078 |  | 54.96988, 37.52707 |
|  | 16-bit | 60 | 0.110 | 0.0250 | 0.00453 | 0.00207 | 0.00166 | 0.00168 | 0.00173 |  | -0.000008, +0.000014 from f32 |
| `turn_medium` | f32 | 100 | 0.266 | 0.0724 | 0.0165 | 0.00418 | 0.00115 | 0.000305 | 0.000099 |  | 47.33486, 42.45162 |
|  | 16-bit | 100 | 0.264 | 0.0722 | 0.0152 | 0.00424 | 0.00191 | 0.000965 | 0.000945 |  | -0.000003, +0.000012 from f32 |
| `flop_small` | f32 | 60 | 0.0710 | 0.0159 | 0.00336 | 0.00132 | 0.000548 | 0.000192 | 0.000090 |  | 56.62725, 33.63695 |
|  | 16-bit | 50 | 0.0529 | 0.0157 | 0.00361 | 0.00198 | 0.00139 | 0.00116 | 0.00142 |  | -0.000129, -0.000008 from f32 |
| `flop_tiny` | f32 | 50 | 0.0574 | 0.0129 | 0.00186 | 0.000630 | 0.000227 | 0.000080 | 0.000048 |  | 52.14883, 40.66633 |
|  | 16-bit | 50 | 0.0543 | 0.0103 | 0.00182 | 0.000916 | 0.00103 | 0.000889 | 0.000986 |  | -0.000008, +0.000026 from f32 |
| `flop_monotone` | f32 | 50 | 0.0688 | 0.0209 | 0.00220 | 0.000507 | 0.000170 | 0.000048 |  |  | 35.12629, 57.21485 |
|  | 16-bit | 50 | 0.0785 | 0.0225 | 0.00295 | 0.000896 | 0.000751 | 0.000936 |  |  | -0.000060, +0.000022 from f32 |
| `flop_two_tone` | f32 | 40 | 0.0248 | 0.00616 | 0.00108 | 0.000343 | 0.000117 | 0.000033 |  |  | 34.90238, 57.10245 |
|  | 16-bit | 40 | 0.0240 | 0.00619 | 0.00114 | 0.000448 | 0.000469 | 0.000297 |  |  | -0.000015, +0.000044 from f32 |
| `flop_paired` | f32 | 60 | 0.102 | 0.0240 | 0.00319 | 0.000928 | 0.000274 | 0.000083 |  |  | 56.21035, 35.55991 |
|  | 16-bit | 60 | 0.0827 | 0.0173 | 0.00748 | 0.00158 | 0.000575 | 0.000432 |  |  | -0.000005, +0.000013 from f32 |
| `turn_four_flush` | f32 | 100 | 0.260 | 0.0507 | 0.00882 | 0.00273 | 0.000755 | 0.000155 |  |  | 56.30366, 36.66973 |
|  | 16-bit | 100 | 0.265 | 0.0489 | 0.00909 | 0.00405 | 0.00308 | 0.00263 |  |  | -0.000033, -0.000241 from f32 |
| `flop_broken` | f32 | 50 | 0.0613 | 0.0149 | 0.00302 | 0.00104 | 0.000414 | 0.000135 |  |  | 33.07873, 59.16908 |
|  | 16-bit | 50 | 0.0604 | 0.0168 | 0.00292 | 0.00138 | 0.00104 | 0.00102 |  |  | -0.000023, +0.000010 from f32 |
| `flop_monotone_wide` | f32 | 40 | 0.0181 | 0.00424 | 0.000710 | 0.000172 | 0.000048 |  |  |  | 40.99557, 51.17034 |
|  | 16-bit | 40 | 0.0185 | 0.00443 | 0.000736 | 0.000210 | 0.000083 |  |  |  | -0.000006, -0.000003 from f32 |
| `turn_srp` | f32 | 190 | 0.912 | 0.252 | 0.0644 | 0.0161 | 0.00491 |  |  |  | 33.09145, 57.66703 |
|  | 16-bit | 190 | 0.890 | 0.258 | 0.0497 | 0.0155 | 0.00499 |  |  |  | +0.000026, -0.000172 from f32 |
| `flop_srp` | f32 | 80 | 0.164 | 0.0384 | 0.00602 | 0.00150 | 0.000413 |  |  |  | 29.54492, 58.08200 |
|  | 16-bit | 80 | 0.166 | 0.0387 | 0.00610 | 0.00154 | 0.00122 |  |  |  | +0.000371, +0.000039 from f32 |
| `monotone_pot` | f32 | 90 | 0.205 | 0.0527 | 0.00984 | 0.00285 | 0.000841 | 0.000165 |  |  | 41.84828, 58.15172 |
|  | 16-bit | 90 | 0.207 | 0.0533 | 0.00986 | 0.00289 | 0.000931 | 0.000330 |  |  | -0.000010, +0.000007 from f32 |
| `paired_raise` | f32 | 100 | 0.246 | 0.0701 | 0.0113 | 0.0236 | 0.00359 |  |  |  | 30.60799, 59.68452 |
|  | 16-bit | 100 | 0.262 | 0.0675 | 0.0118 | 0.00319 | 0.00132 |  |  |  | +0.000720, -0.000605 from f32 |
| `two_tone_raked` | f32 | 70 | 0.116 | 0.0317 | 0.00635 | 0.00189 | 0.000583 |  |  |  | 36.82017, 52.67552 |
|  | 16-bit | 70 | 0.117 | 0.0322 | 0.00665 | 0.00199 | 0.000648 |  |  |  | +0.000003, +0.000013 from f32 |
| `dry_rainbow` | f32 | 90 | 0.213 | 0.0502 | 0.00843 | 0.00237 | 0.000702 |  |  |  | 33.71393, 66.28607 |
|  | 16-bit | 90 | 0.213 | 0.0503 | 0.00968 | 0.00255 | 0.000771 |  |  |  | -0.000010, +0.000012 from f32 |

What it shows:

- **To 0.3% of the pot**, the default solve stops at the same measurement under both storages on 17 of the 19 spots, and sooner with 16-bit storage on `deep_high_spr` (320 iterations against 350) and `flop_small` (50 against 60).
- **To 1,000 iterations**, well past that, the two are close, and either can be ahead, as two runs that round differently are (DECISIONS P20): at 1,000 iterations within a factor of 1.8 of each other on every spot but `paired_raise`, and within 8% on the other benchmark and reference spots, which have about 300 hands a side. On `paired_raise` 16-bit storage is well ahead there, because f32's exploitability rises from 0.0113% at 500 iterations to 0.0236% at 1,000 before falling again.
- **Then 16-bit storage levels off where f32 goes on down.** Followed to 20,000 iterations, the river spots level off at 0.0002% of the pot (`wet_oop_polarized`), 0.0003% to 0.0005% (`four_flush`) and 0.003% (`deep_high_spr`), where f32 reaches 0.00003%, 0.00002% and 0.00035%. The small turn and flop spots, followed to 5,000 or 10,000 iterations, level off at 0.0003% (`flop_two_tone`) to 0.0026% (`turn_four_flush`), where f32 reaches 0.00003% to 0.00016%. The larger spots are still near f32 at their last count, 2,000 iterations or 5,000 on `monotone_pot`: within 5% on `turn_srp` and within 12% on `two_tone_raked`, 1.7 times f32 on `flop_monotone_wide`, 2.0 times on `monotone_pot` (0.00033% against 0.00016%), and 3.0 times on `flop_srp` (0.00122% against 0.00041%), whose 16-bit run flattens from 1,000 iterations on. On `dry_rainbow`, which nothing merges, 16-bit storage is within 10% of f32 at 2,000 iterations (0.00077% against 0.00070%).
- **0.03% of the pot**, where the gate compares solves, is passed at the same count of those measured under both storages on every spot, and every level at which 16-bit storage stops is at least ten times below it.
- **The values** at the last count are within 0.0007% of the pot of f32's on `paired_raise`, and within 0.0004% on every other spot.

### How the rounding was chosen

The work began with rounding to nearest, the simplest rule, with an offset drawn per node and iteration from a hash as the planned remedy if that set a floor. Both were measured, with the offsets of a Weyl sequence, with each half of the storage in `f32` and the other in 16 bits, and with exact `f32` sums quantized only when the average is read, which is what the representation alone loses. On Leduc, in chips, from the solver of `pk_cfr::public_leduc`:

| Storage | Schedule | 1,000 | 3,000 | 10,000 | 30,000 |
| --- | --- | --- | --- | --- | --- |
| `f32` | DCFR | 1.88e-4 | 1.95e-5 | 1.51e-5 | 3.61e-5 |
| both halves rounded to nearest | DCFR | 3.39e-4 | 4.36e-3 | 3.24e-2 | 9.77e-2 |
| regrets to nearest, sums with a hashed offset | DCFR | 3.43e-4 | 7.54e-4 | 1.08e-3 | 2.34e-3 |
| regrets to nearest, sums with the Weyl offsets | DCFR | 2.63e-4 | 1.90e-4 | 2.11e-4 | 2.36e-4 |
| `f32` regrets, sums rounded to nearest | DCFR | 4.79e-4 | 5.14e-3 | 3.19e-2 | 9.77e-2 |
| 16-bit regrets rounded to nearest, `f32` sums | DCFR | 1.57e-4 | 1.73e-5 | 1.49e-5 | 3.64e-5 |
| `f32` sums quantized to 16 bits when read | DCFR | 1.90e-4 | 2.49e-5 | 2.19e-5 | 4.75e-5 |
| as shipped: both halves with the Weyl offsets | DCFR | 3.44e-4 | 2.05e-4 | 2.45e-4 | 3.25e-4 |
| `f32` | linear CFR | 5.18e-3 | 2.13e-3 | 1.28e-3 | 5.40e-4 |
| regrets to nearest, sums with the Weyl offsets | linear CFR | 4.63e-3 | 2.93e-3 | 5.23e-3 | 2.65e-2 |
| as shipped | linear CFR | 5.63e-3 | 2.85e-3 | 1.48e-3 | 1.33e-3 |
| `f32` | CFR | 1.29e-2 | 5.24e-3 | 2.03e-3 | 9.47e-4 |
| regrets to nearest, sums with the Weyl offsets | CFR | 1.18e-2 | 5.78e-3 | 8.60e-3 | 7.89e-2 |
| as shipped | CFR | 1.19e-2 | 4.81e-3 | 2.13e-3 | 1.43e-3 |

And postflop, under DCFR on 16 threads, in percent of the pot, with the regrets rounded to nearest in each row but `f32`'s:

| Spot | Sums rounded | 1,000 | 2,000 or 3,000 |
| --- | --- | --- | --- |
| `turn_small` | `f32` | 0.00117 | 0.000190 (3,000) |
| | to nearest | 0.00430 | 0.0308 |
| | with a hashed offset | 0.00301 | 0.00454 |
| | with the Weyl offsets | 0.00219 | 0.00157 |
| `turn_srp` | `f32` | 0.0161 | 0.00491 (2,000) |
| | to nearest | 0.0170 | 0.0164 |
| | with a hashed offset | 0.0159 | 0.00611 |
| | with the Weyl offsets | 0.0159 | 0.00520 |
| `monotone_pot` | `f32` | 0.00285 | 0.000841 (2,000) |
| | to nearest | 0.00315 | 0.00301 |
| | with a hashed offset | 0.00297 | 0.00121 |
| | with the Weyl offsets | 0.00288 | 0.000892 |

So the sums are what costs: the regrets in 16 bits with `f32` sums are as good as `f32` under DCFR, and exact sums quantized only when read lose little, so it is their accumulation that loses. Rounded to nearest, a sum's increment, about 3/t of it an iteration under DCFR, falls below half a step for every entry but the largest after a few thousand iterations, and the average strategy freezes and then grows worse. A hashed offset is right on average, but its errors add up like a random walk, and the floor grows as the square root of the iterations. The Weyl offsets' errors cancel for a value that changes slowly, and the floor is flat. Under CFR and linear CFR the regrets also need them: those schedules do not halve negative regrets, so a node's scale grows with its dominated action's regret, and its other regrets' changes fall below half a step. The program and every run's output are in the scratch folder of #41, outside the repository.

### Time

One iteration as the solve runs it, merged, on a warm solver after 6 iterations in a pool of the thread count timed, by a program outside the repository built against `404cad9` and against the change, with `f32` storage (off) and with 16-bit storage (on). The three ran in 4 rounds of alternating order (now, off, on, on, off, now, then the reverse), 3 timings an invocation on one thread and 6 on 16, the machine otherwise idle. Minimum, and in brackets the median, of 24 timings on one thread and 48 on 16:

| Spot | Threads | `404cad9` | Off | On | Off against `404cad9` | On against off |
| --- | --- | --- | --- | --- | --- | --- |
| `flop_srp` | 1 | 1.154 s (1.211) | 1.147 s (1.182) | 1.381 s (1.457) | −0.6% (−2.4%) | +20.4% (+23.2%) |
| `flop_srp` | 16 | 0.1109 s (0.1184) | 0.1073 s (0.1185) | 0.1332 s (0.1428) | −3.3% (+0.1%) | +24.1% (+20.5%) |
| `monotone_pot` | 1 | 0.781 s (0.831) | 0.749 s (0.797) | 0.934 s (0.993) | −4.0% (−4.1%) | +24.7% (+24.7%) |
| `monotone_pot` | 16 | 0.0794 s (0.0890) | 0.0792 s (0.0871) | 0.0964 s (0.1049) | −0.3% (−2.1%) | +21.7% (+20.4%) |

The minima of single invocations spread by 3% to 9% on one thread and 7% to 16% on 16, so the change with the option off is within the noise of `404cad9`: on `flop_srp` on one thread the two builds' invocations range over 1.147–1.183 s and 1.154–1.226 s. With the option on, every invocation is slower than every one with it off, on one thread by a fifth to a quarter. That is the encoding's price, untuned: the decoding of each regret, the scan for the largest and the second pass that writes the codes, at every node of the traverser. A measurement is unchanged, since it reads an `f32` profile, so a whole solve pays less: to 0.3% of the pot on 16 threads, `solve_spot`, two runs each in alternating order,

| Spot | Iterations | `404cad9` | Off | On | Peak resident: `404cad9`, off, on | Estimate, total: off, on |
| --- | --- | --- | --- | --- | --- | --- |
| `turn_srp` | 190 | 4.85 s, 4.74 s | 4.91 s, 4.77 s | 5.52 s, 5.41 s | 110.5 and 107.6 MB, 73.9 and 73.6 MB, 58.4 and 57.0 MB | 79.0 MB, 64.5 MB |
| `flop_srp` | 80 | 15.71 s, 15.73 s | 15.26 s, 15.64 s | 17.49 s, 17.25 s | 919 MB, 574 MB, 444 MB | 613 MB, 478 MB |
| `monotone_pot` | 90 | 17.82 s, 16.98 s | 16.85 s, 17.07 s | 18.52 s, 18.93 s | 1.07 GB, 581 MB, 491 MB | 615 MB, 523 MB |

Every solve stopped at the same iteration under both storages, at the same exploitability with the option off as on `404cad9` (0.2778%, 0.2530% and 0.2552% of the pot) and at 0.2840%, 0.2560% and 0.2573% with it on. With 16-bit storage a solve takes 10% to 15% longer and holds 23% (`flop_srp`) and 16% (`monotone_pot`) less resident memory than with `f32` storage, and 52% and 54% less than on `404cad9`. The estimate's total came 6% to 8% above the peak resident memory on the flops, and 7% to 13% on `turn_srp`.

A second set of the same solves, four of each on a machine that was not idle, so that only its ratios and its memory count: the same iterations and exploitabilities; with the option off within the noise of `404cad9` (5.4–6.0 s against 5.1–6.2 s, 15.5–23.4 s against 16.0–24.3 s, 19.5–20.3 s against 19.1–21.0 s); with it on, 6% to 13% longer than off by the means of the four runs; and peak resident memory of 76.4–77.8 MB and 59.2–65.4 MB on `turn_srp`, 575.5–577.1 MB and 445.4–447.6 MB on `flop_srp`, and 582.8–586.7 MB and 492.7–493.4 MB on `monotone_pot`, off and on. The estimate's total was 5% to 7% above the flops' peaks. On `turn_srp` it was 2% to 3% above with the option off, and with it on from 1.4% below the peak to 9% above: the resident peak of a solve this small moves by up to 6 MB between identical runs, which is more than the estimate's allowance for the process leaves spare.

## What a real flop solve costs

A 100bb single-raised pot on the flop, pot 5.5bb and stacks 97.5bb, with `flop_srp`'s ranges (318 and 295 hands, about 300 a side) and three trees. The memory is the estimate, with the default options; the iteration was timed on the same afternoon as the baseline, one tree after another, so the ratios hold better than the seconds.

| Tree | Public nodes | Player nodes | Terminals | Memory: total (heap) | One iteration | Against (a) |
| --- | --- | --- | --- | --- | --- | --- |
| (a) one half-pot bet a street, no raise (`flop_srp`) | 191,844 | 85,264 | 106,136 | 1.15 GB (1.05 GB) | 2.4–3.0 s (1.9–2.1 s earlier) | 1 |
| (b) as (a), with all-in offered on the river as a bet and as a raise | 445,860 | 169,936 | 275,480 | 2.75 GB (2.54 GB) | 6.8–7.5 s | 2.5× |
| (b′) as (a), with all-in on the river as a bet only | 318,852 | 127,600 | 190,808 | 1.94 GB (1.79 GB) | 4.7–5.1 s | 1.75× |
| (c) one half-pot bet and one raise to 3× a street | 885,690 | 354,276 | 530,184 | 5.33 GB (4.94 GB) | 13.7–14.2 s | 5.0× |

All four are under the node limit of a million, (c) at 89% of it, and under the 10 GB limit. An iteration's time follows the number of terminals closely, and a solve adds a measurement every 10 iterations at about 1.8 iterations each.

Tree (a) solved to its target of 0.3% of the pot in 80 iterations, ending at 0.25%, in 268 s with its measurements (3.35 s an iteration all told), at a peak resident memory of 1.08 GB. At as many iterations, (b) would take about 11 minutes and (c) about 22. A tree with more actions usually needs more iterations to reach the same exploitability, so those are lower bounds: today, single-threaded on this machine, a flop solve with a raise on every street is a matter of half an hour or more and about 5 GB.

## The solves of the M4 gate

Every test spot solved by `solve_spot` on the code the gate was run on (`9c81bc5`) on 2026-11-25, with the default options: 16 threads, `f32` storage, merged where the spot has a symmetry. Each solve is a record in `runs/log.jsonl`, which the table is read from: the default solve to 0.3% of the pot, and for the turn and flop spots the gate compares with the reference a second solve to 0.03%, where it compares them. The estimate is its total, with its allowances, which is what a solve is refused on.

| Tree | Public nodes | Hands | To 0.3%: iterations, time | To 0.03%: iterations, time | Estimate | Peak resident memory | Estimate over resident |
| --- | --- | --- | --- | --- | --- | --- | --- |
| the nine river spots | 9 to 87 | 12 to 315 | 30 to 350, at most 0.26 s | | 16.8–17.4 MB | 7.0–7.8 MB | 2.2–2.4 |
| turn `called_flop_raise_allin` | 2,379 | 358, 412 | 90, 0.71 s | 300, 2.17 s | 34.7 MB | 28.5 MB, 32.5 MB | 1.22, 1.07 |
| turn `checked_flop_two_bets` | 3,615 | 438, 422 | 70, 0.64 s | 240, 2.07 s | 40.7 MB | 36.1 MB, 38.1 MB | 1.13, 1.07 |
| turn `three_bet_low_spr` | 3,237 | 99, 150 | 60, 0.25 s | 220, 0.77 s | 24.6 MB | 17.1 MB, 17.6 MB | 1.44, 1.39 |
| `turn_srp` | 16,317 | 313, 291 | 190, 4.92 s | | 79.0 MB | 76.5 MB | 1.03 |
| flop `dry_rainbow` | 191,844 | 452, 422 | 90, 31.8 s | 260, 88.2 s | 1,107 MB | 1,058 MB, 1,059 MB | 1.05 |
| flop `monotone_pot` | 191,844 | 450, 431 | 90, 16.5 s | 280, 54.0 s | 615 MB | 584 MB, 586 MB | 1.05 |
| flop `paired_raise` | 319,740 | 127, 126 | 100, 14.5 s | 310, 44.0 s | 475 MB | 424 MB, 426 MB | 1.12 |
| flop `two_tone_raked` | 191,844 | 438, 422 | 70, 18.1 s | 210, 58.1 s | 828 MB | 790 MB, 792 MB | 1.05 |
| `flop_srp` | 191,844 | 318, 295 | 80, 15.1 s | | 613 MB | 577 MB | 1.06 |

The estimate was at or above the peak resident memory of every solve: 5% to 12% above on the flops, 3% to 44% on the turn spots, and more than double on the rivers, where a solve holds a few hundred kB and the estimate's 16 MiB for the process is nearly all of it. `dry_rainbow` is the largest and the slowest because nothing merges on an unpaired rainbow flop. On a solve of under 100 MB the resident peak moves by several MB from run to run, and in one run of `turn_srp` with 16-bit storage it came out 1.4% above the estimate ([Time](#time), above).

## Solution files (#45)

What a [solution file](ARCHITECTURE.md#solution-file) takes on disk, with and without its river, how long it takes to save and to load, the most memory each holds, and what quantizing the strategy costs in exploitability, for every spot under `reference/spots` and the two benchmark spots. The example `solution_file_sizes` prints the table's rows, and with `--compression` the rows of the comparison below it, for the spots it is given:

```bash
cargo run --release -p pk-postflop --example solution_file_sizes
cargo run --release -p pk-postflop --example solution_file_sizes -- --compression crates/postflop/benches/data/flop_srp.toml
```

Each spot is solved with the default options, to 0.3% of the pot on 16 threads, then saved with every street and without the river, and loaded back, whole and up to the turn. The sizes are exact, and the same on every run. The times were taken on 2026-11-25 while the command line was being built and tested on the same machine, so they are rough; saving and loading run on one thread. The heap is counted by an allocator that keeps the most held at once: the solve's peak from nothing held, then what the solution it returns holds, then the save's peak above that solution, and the load's peak from nothing held, zstd's working memory included. Beside them is what the process holds at the save's peak, the solution and the save together, and what `estimate_save_memory` gives for it, its heap before the allowances. Raw sizes are the sections' before compression, at zstd level 3.

| Spot | Public nodes | Strategies, raw | EVs, raw | File | File without the river | Save | Load | Load to the turn | Heap: solve's peak; solution; save's peak above it; load's peak | Save's peak in all: measured, estimated | Exploitability: solved, stored |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `deep_high_spr` | 87 | 52.1 kB | 36.4 kB | 72.1 kB | | 0.03 s | 1.8 ms | | 532 kB; 155 kB; 969 kB; 319 kB | 1.12 MB, 1.23 MB | 0.294742%, 0.294697% |
| `double_paired_ties` | 21 | 10.8 kB | 8.6 kB | 13.8 kB | | 0.03 s | 1.0 ms | | 183 kB; 52 kB; 365 kB; 163 kB | 417 kB, 465 kB | 0.281495%, 0.281447% |
| `dry_ip_polarized` | 27 | 5.4 kB | 4.2 kB | 9.2 kB | | 0.02 s | 0.8 ms | | 84 kB; 27 kB; 213 kB; 132 kB | 239 kB, 265 kB | 0.205192%, 0.205163% |
| `dry_wide_single_bet` | 9 | 4.3 kB | 4.3 kB | 8.5 kB | | 0.02 s | 1.0 ms | | 113 kB; 36 kB; 202 kB; 141 kB | 238 kB, 273 kB | 0.215164%, 0.215083% |
| `four_flush` | 21 | 7.0 kB | 5.6 kB | 7.5 kB | | 0.02 s | 1.0 ms | | 132 kB; 36 kB; 228 kB; 141 kB | 264 kB, 281 kB | 0.208264%, 0.208251% |
| `paired_low_spr` | 21 | 3.1 kB | 2.5 kB | 5.4 kB | | 0.02 s | 0.7 ms | | 59 kB; 20 kB; 141 kB; 121 kB | 160 kB, 173 kB | 0.273452%, 0.273346% |
| `toy_polarized` | 9 | 272 B | 272 B | 2.0 kB | | 0.02 s | 0.7 ms | | 11 kB; 6 kB; 68 kB; 103 kB | 74 kB, 84 kB | 0.285749%, 0.285670% |
| `wet_oop_polarized` | 15 | 2.5 kB | 2.1 kB | 4.5 kB | | 0.02 s | 1.1 ms | | 50 kB; 17 kB; 134 kB; 117 kB | 151 kB, 169 kB | 0.245552%, 0.245518% |
| `wet_wide_two_bets` | 27 | 11.6 kB | 9.0 kB | 19.9 kB | | 0.02 s | 1.2 ms | | 170 kB; 49 kB; 373 kB; 163 kB | 423 kB, 464 kB | 0.226775%, 0.226817% |
| turn `called_flop_raise_allin` | 2,379 | 1.5 MB | 1.5 MB | 2.2 MB | 28.8 kB | 0.16 s | 0.02 s | 9.5 ms | 16.6 MB; 4.6 MB; 8.2 MB; 7.5 MB | 12.8 MB, 13.5 MB | 0.294897%, 0.294860% |
| turn `checked_flop_two_bets` | 3,615 | 2.9 MB | 2.5 MB | 3.5 MB | 17.6 kB | 0.26 s | 0.04 s | 0.01 s | 22.1 MB; 7.6 MB; 12.8 MB; 12.5 MB | 20.4 MB, 20.5 MB | 0.247625%, 0.247560% |
| turn `three_bet_low_spr` | 3,237 | 722 kB | 578 kB | 722 kB | 8.2 kB | 0.11 s | 0.01 s | 6.0 ms | 7.0 MB; 2.2 MB; 4.8 MB; 3.4 MB | 7.0 MB, 7.4 MB | 0.268129%, 0.268104% |
| `turn_srp` | 16,317 | 9.4 MB | 7.0 MB | 10.4 MB | 29.1 kB | 1.07 s | 0.11 s | 0.01 s | 57.4 MB; 21.6 MB; 34.9 MB; 35.8 MB | 56.6 MB, 60.1 MB | 0.277797%, 0.277813% |
| flop `dry_rainbow` | 191,844 | 149.0 MB | 149.0 MB | 224.5 MB | 1.8 MB | 18.3 s | 2.11 s | 0.34 s | 1.01 GB; 350 MB; 558 MB; 650 MB | 908 MB, 958 MB | 0.266161%, 0.266110% |
| flop `monotone_pot` | 191,844 | 150.2 MB | 150.2 MB | 144.7 MB | 945 kB | 15.5 s | 2.15 s | 0.31 s | 553 MB; 352 MB; 528 MB; 655 MB | 881 MB, 966 MB | 0.255236%, 0.255203% |
| flop `paired_raise` | 319,740 | 71.9 MB | 71.9 MB | 86.4 MB | 741 kB | 8.05 s | 1.13 s | 0.13 s | 410 MB; 185 MB; 273 MB; 335 MB | 458 MB, 488 MB | 0.245676%, 0.245647% |
| flop `two_tone_raked` | 191,844 | 146.7 MB | 146.7 MB | 193.4 MB | 1.4 MB | 17.2 s | 2.20 s | 0.30 s | 749 MB; 345 MB; 536 MB; 641 MB | 881 MB, 943 MB | 0.229457%, 0.229436% |
| `flop_srp` | 191,844 | 104.5 MB | 104.5 MB | 138.7 MB | 978 kB | 13.2 s | 1.63 s | 0.25 s | 547 MB; 255 MB; 386 MB; 467 MB | 641 MB, 684 MB | 0.252977%, 0.252942% |

A river spot's file has no river to leave out. A flop tree whose player nodes all have two actions has as many raw bytes of codes, two an action and hand, as of EVs, four a hand.

- **The river is nearly all of a file.** Without it a flop file keeps 0.65% to 0.86% of its bytes, 0.7 to 1.8 MB against 86 to 225 MB, and a turn file 0.28% to 1.3%. Loading a flop file's first two streets takes 0.15 to 0.36 s, against 0.94 to 2.43 s for the whole file, and most of it is building the game.
- **The EVs are about half of every file**: 40% to 54% of the turn and flop files, the most on `two_tone_raked` and `dry_rainbow`, and 30% to 44% of the river files but `toy_polarized`'s, which is mostly its header. They compress less than the codes: at level 3 `dry_rainbow`'s river codes take 69% of their raw size and its river EVs 81%.
- **Quantizing** changed the exploitability by −0.000106 to +0.000042 points of the pot, and lowered it on 16 of the 18 spots: at most 0.4% of the 0.03% the gates compare at.
- **Saving** a flop takes 8 to 18 s on one thread, from half the time its solve took on 16 threads to about as long. Measured apart on `dry_rainbow`, quantizing takes 1.9 s, the exploitability 4.3 s and the EVs 3.6 s, and compressing the sections about 5 s at level 3 (below); the rest is writing 225 MB and flushing it to disk. The exploitability's walks give the same bits on any number of threads, and the sections could be compressed side by side, so a save could use the solve's threads; nothing has been sped up yet.
- **The memory of a save.** A save holds the solution it is given; a quantized copy of its strategy, which the exploitability and the EVs are measured on; the compressed strategy sections; and, while it works out the EVs, the raw EV sections of the streets it keeps, 4 bytes for each hand at each of their player nodes. Each node's codes go to their street's zstd encoder as they are made, the EVs go from their walk to their sections, the quantized strategy is dropped before the EV sections are compressed, and each raw EV section once it is. Until this change it also held each street's raw codes, and the `Option<f64>` for each hand at every player node that `node_values` gives, 601 MB on `dry_rainbow`; the file it writes is the same, byte for byte, on every spot of the table. What the process holds at the save's peak, the solution and the save together, before the change (measured on 2026-11-25 as the table above was at `cd1a19d`) and after, beside the solve's peak, and what `estimate_save_memory` gives, its heap and its total with the allowances:

  | Spot | Solve's peak | Save's peak, before | Save's peak, after | Estimated heap | Estimated total |
  | --- | --- | --- | --- | --- | --- |
  | flop `dry_rainbow` | 1.01 GB | 1.54 GB | 908 MB | 958 MB | 1.04 GB |
  | flop `monotone_pot` | 553 MB | 1.55 GB | 881 MB | 966 MB | 1.05 GB |
  | flop `paired_raise` | 410 MB | 774 MB | 458 MB | 488 MB | 549 MB |
  | flop `two_tone_raked` | 749 MB | 1.51 GB | 881 MB | 943 MB | 1.03 GB |
  | `flop_srp` | 547 MB | 1.06 GB | 641 MB | 684 MB | 752 MB |
  | `turn_srp` | 57.4 MB | 84.6 MB | 56.6 MB | 60.1 MB | 81.2 MB |

  On the flops the save's peak fell by 40% to 43%, and on `turn_srp` by 33%, and is now while it works out the EVs. It is 0.9 times the solve's peak where nothing merges (`dry_rainbow`) and 1.1 to 1.6 times where the solve merges, since the strategy is on the full tree; most of what is left is the quantized copy, as large as the solution's strategy, which a save that takes `&Solution` needs. The estimated heap is never below the measured peak: 5.5% to 9.6% above it on the flops, 0.3% to 6.2% on the turn spots and 6% to 14% on the river spots, whose saves are of less than 1.2 MB. It is above by the most where the sections compress the most, since it counts each section as the room zstd's bound gives it. The heap now includes zstd's working memory, which zstd took from the C allocator before this change, unseen by the counting allocator, and now takes from Rust's: a few MB on a flop, and most of a river spot's save, whose row in the table is higher than before for that reason alone.

**Compression.** The sections of a few spots at other zstd levels, and with each number's bytes written apart, the low bytes of every code and then the high bytes, or an EV's four bytes in four planes, from `solution_file_sizes --compression`; times are for one section on one thread:

| Spot | Section | Raw | Level 1 | Level 3 | Level 9 | Level 19 | Level 3, bytes apart | Level 19, bytes apart | Time at levels 1, 3, 9 and 19 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `deep_high_spr` | `strategy.river` | 52.1 kB | 41.2 kB | 40.6 kB | 40.0 kB | 39.3 kB | 38.8 kB | 36.0 kB | 0.5 ms, 0.8 ms, 2.2 ms, 0.02 s |
| `deep_high_spr` | `ev.river` | 36.4 kB | 29.9 kB | 29.8 kB | 29.5 kB | 28.6 kB | 25.5 kB | 23.5 kB | 0.3 ms, 0.4 ms, 1.0 ms, 8.5 ms |
| `called_flop_raise_allin` | `strategy.river` | 1.5 MB | 1.0 MB | 1.0 MB | 1.0 MB | 968 kB | 951 kB | 872 kB | 9.1 ms, 0.02 s, 0.06 s, 0.63 s |
| `called_flop_raise_allin` | `ev.river` | 1.5 MB | 1.2 MB | 1.2 MB | 1.2 MB | 1.1 MB | 955 kB | 893 kB | 9.3 ms, 0.02 s, 0.06 s, 0.47 s |
| `turn_srp` | `strategy.river` | 9.4 MB | 6.4 MB | 6.2 MB | 6.1 MB | 5.7 MB | 6.3 MB | 5.9 MB | 0.07 s, 0.15 s, 0.49 s, 5.35 s |
| `turn_srp` | `ev.river` | 7.0 MB | 4.6 MB | 4.2 MB | 4.1 MB | 3.8 MB | 4.3 MB | 4.0 MB | 0.06 s, 0.13 s, 0.34 s, 3.03 s |
| `flop_srp` | `strategy.turn` | 721 kB | 503 kB | 488 kB | 484 kB | 451 kB | 497 kB | 463 kB | 4.9 ms, 0.01 s, 0.03 s, 0.26 s |
| `flop_srp` | `strategy.river` | 103.8 MB | 66.2 MB | 64.4 MB | 58.0 MB | 52.5 MB | 64.0 MB | 54.4 MB | 0.71 s, 1.64 s, 4.78 s, 74.3 s |
| `flop_srp` | `ev.river` | 103.8 MB | 77.0 MB | 73.3 MB | 60.9 MB | 54.8 MB | 65.0 MB | 57.1 MB | 0.79 s, 1.92 s, 4.72 s, 69.9 s |
| `dry_rainbow` | `strategy.river` | 148.0 MB | 103.9 MB | 102.6 MB | 102.0 MB | 98.3 MB | 101.5 MB | 94.0 MB | 1.00 s, 2.53 s, 7.69 s, 97.6 s |
| `dry_rainbow` | `ev.river` | 148.0 MB | 122.9 MB | 120.0 MB | 119.6 MB | 118.9 MB | 102.8 MB | 96.6 MB | 0.95 s, 2.75 s, 7.85 s, 88.1 s |

On the river sections of the two large flops, which are nearly all of their files, level 9 is 0.3% to 17% smaller than level 3 for about three times its time, level 19 0.9% to 25% smaller for 40 to 45 times, and level 1 1% to 5% larger in 0.4 of the time. The gain depends on the spot: `flop_srp`'s sections shrink with the level and `dry_rainbow`'s hardly do. Level 3, zstd's default, is the simplest choice, and the files use it (DECISIONS P68). Writing the codes' bytes apart changed the strategy sections by −5% to +4%, and by −1% on the large flops, so the codes are written whole. Written apart, the EVs are 11% to 20% smaller on the large rivers, `dry_rainbow`'s 120.0 MB becoming 102.8 MB, and 2% larger on `turn_srp`'s river (6% on a small flop test spot). They are written whole, as `f32`, by the owner's decision: the planes help complete flop files only, while a viewer reads the flop and the turn, under 2 MB, and they can come with a format version of their own if complete flop files need to be smaller (DECISIONS P68).

## The runs of the M5 gate

The M5 gate ([#50](https://github.com/Ollienel777/poker-solver/issues/50)) asks for a spot solved from a range file through the command line, saved, loaded and inspected, and for a real spot from `reference/ranges/a/BTN_vs_BB_SRP.toml` compared with the reference solver. Both were run on 2026-11-25 on the development machine, on 16 threads, with the `solver` binary built in release at `4d55ed5`, by the two slow tests that hold them:

```bash
cargo test --release -p pk-cli --test inspect -- --ignored --nocapture
PK_REFERENCE_SOLVER='["<path to postflop-ref>", "{spot}", "{out}"]' cargo test --release -p pk-cli --test compare -- --ignored --nocapture
```

The spot is the range file on the flop Ks7d2c under `configs/trees/one_bet.toml`, one half-pot bet a street and no raises: 452 and 422 hands, and 191,844 public nodes from 117 betting nodes. Config A's own tree there has 9,789,026 nodes, over the limit of a million, and is refused. The range file is illustrative, not recorded by hand, so these runs show that the gate's path works and what it costs; the gate's comparison is the same run on the ranges of [#49](https://github.com/Ollienel777/poker-solver/issues/49).

| Run | Result |
| --- | --- |
| `solve-postflop` to 0.3% of the pot | 70 iterations, 28 to 30 s, 0.2923% of the pot; 1.06 GB resident against estimates of 1.11 GB to solve and 1.04 GB to save |
| its solution file | 226.2 MB, saved in 16 to 17 s; 1.8 MB, saved in 10 s, with `--last-street turn`; as stored, 0.2922% of the pot |
| `inspect` at the root of the 226.2 MB file | 0.28 s for the command, reading none of the river |
| `inspect` at a river node of the whole file | 1.9 s |
| `inspect` at the same river node of the file without its river | the river solved again to 0.0088% of its pot in 130 iterations and 14 ms; 0.68 s in the test, its own check of the numbers included |
| `solve-postflop --target 0.03` | 220 iterations, 84 s, 0.0299% of the pot; its file is 218.1 MB, saved in 15 s, and as stored 0.0298% |
| the reference on the same spot, run by `compare --reference` | 190 iterations, 42 s, 0.0297% of the pot by its own figure; its dump holds the flop and the turn, 13.3 MB |
| `compare`, the reference's solve apart | 13 s to load, map and compare |

The comparison passes every check under the gates' tolerances (DECISIONS D20, D21):

| Check | Measured | Limit |
| --- | --- | --- |
| Exploitability, ours, measured here | 0.0298% of the pot | 0.3% |
| Exploitability, the reference's, as it reports it | 0.0297% of the pot | 0.3% |
| Values at the root, ours against the reference's | 0.0084% of the pot apart for OOP, 0.0074% for IP | 0.2% |
| Frequencies on the flop, 3 of 4 nodes checked | 0.265 points apart at the most | 2 points |
| Frequencies on the turn, 392 of 588 nodes checked | 2.766 points apart at the most, 0.208 on average by reach | 10 points |
| Our file's EVs against its strategy's, 395 nodes | 0.0000% of the pot apart | 0.1% |

The river is not compared, since the reference's dump of a flop spot holds the flop and the turn, and for the same reason the reference's exploitability and values are its own figures, which cannot be measured here. The reference reached the target in about half our time, 42 s against 84 s; nothing in M5 changed the solver's speed.

### On ranges recorded by hand

The gate's comparison was run again on 2026-11-26 on `reference/ranges/a/BTN_vs_BB_SRP_recorded.toml`, BTN's open and BB's call of it recorded by hand from a reference ([#49](https://github.com/Ollienel777/poker-solver/issues/49)), which is what `the_gate_flop_compared_with_the_reference` now solves. Same flop, tree, machine and command. The ranges are wider, 578 and 524 hands against 452 and 422, on the same 191,844 public nodes.

| Run | Result |
| --- | --- |
| `solve-postflop --target 0.03` | 230 iterations, 107 s, 0.0276% of the pot; 1.35 GB resident against estimates of 1.38 GB to solve and 1.30 GB to save; its file is 271.6 MB, saved in 22 s, and as stored 0.0276% |
| the reference on the same spot | 200 iterations, 52 s, 0.0276% of the pot by its own figure; its dump is 16.9 MB |
| `compare`, the reference's solve apart | 25 s |

Every check passes:

| Check | Measured | Limit |
| --- | --- | --- |
| Exploitability, ours, measured here | 0.0276% of the pot | 0.3% |
| Exploitability, the reference's, as it reports it | 0.0276% of the pot | 0.3% |
| Values at the root, ours against the reference's | 0.0033% of the pot apart for OOP, 0.0037% for IP | 0.2% |
| Frequencies on the flop, 3 of 4 nodes checked | 0.123 points apart at the most | 2 points |
| Frequencies on the turn, 392 of 588 nodes checked | 2.930 points apart at the most, 0.231 on average by reach | 10 points |
| Our file's EVs against its strategy's, 395 nodes | 0.0000% of the pot apart | 0.1% |

As before, the river is not compared, and the reference's exploitability and values are its own figures.

## The run of the viewer's gate

The viewer's gate ([#95](https://github.com/Ollienel777/poker-solver/issues/95)) asks that `solver serve` answer nodes at every street of the gate's spot as the library has them. `the_gate_flop_solved_from_the_page_and_served_at_every_street`, in `crates/cli/tests/serve.rs`, ran on 2026-11-26 in release on the development machine, 16 threads:

```bash
cargo test --release -p pk-cli --test serve -- --ignored --nocapture
```

The spot is `reference/ranges/a/BTN_vs_BB_SRP_recorded.toml` on Ks7d2c under `configs/trees/one_bet.toml`, started through `POST /api/solve` as the page starts it. Solved to 0.23% of the pot in 80 iterations and saved, 52.6 s in all. Then 11 nodes down one line of play, each equal to what `inspect --json` prints for it:

| Request | Time |
| --- | --- |
| the first node on the flop, which loads the file up to the flop, 65.9 MB by the estimate | 0.39 s |
| the first node on the turn, which loads it up to the turn, 69.8 MB | 0.35 s |
| the first node on the river, which loads it whole, 629.7 MB | 2.3 s |
| every other node: a decision, a deal or an end on a street already loaded | 2 to 4 ms |

The whole test took 68 s.

## The abstraction (M6)

The card abstraction runs once per parameter set, so what matters is the time of a whole build of each street, recorded here as each part lands. The indexer, the river equity table, the histograms and the clustering are each timed on their own, on all 16 threads unless a row says otherwise.

```bash
cargo bench -p pk-core --bench indexer
cargo test --release -p pk-abstraction -- --ignored --nocapture   # the whole tables, timed
```

| Date | Part | What was timed | Time | How |
| --- | --- | --- | --- | --- |
| 2026-12-01 | the hand indexer (#51) | `index` of a river hand, `HandIndexer::hold_em(5)`, one thread | 246 ns a hand | `--bench indexer`, 10,000 fixed hands |
| 2026-12-01 | the hand indexer (#51) | `unindex` of a river index, one thread | 614 ns an index | the same |
| 2026-12-01 | the river equity table (#52) | `RiverEquity::build`: 134,459 boards swept, 123,156,254 counts written | 5.1 s on 16 threads; 50.4 s on one | the slow test in `pk_abstraction::river`, `RAYON_NUM_THREADS=1` for one thread |
| 2026-12-01 | the flop's histograms (#53) | `Histograms::flop`, 50 bins: 1,286,792 hands, 1.39 billion river lookups | 23.6 s on 16 threads | the slow test in `pk_abstraction::histograms` |
| 2026-12-01 | the turn's histograms (#53) | `Histograms::turn`, 50 bins: 13,960,050 hands, 642 million river lookups | 11.4 s on 16 threads | the same |
| 2026-12-01 | k-means on the flop (#54) | `cluster` on the flop's histograms, 50 bins, 200 clusters | seeding 1.3 s; 0.5 s an iteration, on 16 threads | a probe test, removed after; 30 iterations |
| 2026-12-01 | k-means on the turn (#54) | the same on the turn's | seeding 11 s; 4.8 s an iteration | the same; 8 iterations |

Of the 246 ns of `index`, about 150 go to the four suits' colex ranks, whose loops over each suit's cards branch on how many there are. Building with `popcnt` took `index` to 203 ns; the workspace does not set a target CPU, and nothing in M6 is changed for it. At these speeds the 1.39 billion lookups of the flop's histograms cost about 6 minutes on one thread, well under a minute on 16, so the indexer is left as it is until a whole build shows otherwise.

Clustering converges slowly in its tail. On the flop, iteration 10 moved 31,419 of 1,286,792 hands and iteration 30 still 8,582, while the weighted mean distance to a centre fell only from 998.8 to 990.6, in the rows' units of runouts times bins: 0.0183 of equity as earth mover's distance. On the turn, iteration 8 moved 415,416 of 13,960,050 hands at 49.8, 0.0216 of equity. At 4.8 s an iteration, a hundred iterations on the turn take about 8 minutes, so the clustering is left as it is too.

## The builds of the M6 gate

The M6 gate ([#56](https://github.com/Ollienel777/poker-solver/issues/56)) asks that the same parameters and seed give the same tables, byte for byte, and that the bucket count and build time of each street be recorded. `the_gate_buckets_are_the_same_twice_and_pass_the_spot_checks`, in `crates/cli/tests/buckets.rs`, ran on 2026-12-01 in release, on the M6 branch: it built each street with `solver build-buckets` and its defaults (200 buckets, 50 bins, at most 100 iterations, seed 1), on all 16 threads and again on 8, and compared the two files' hashes and bytes. It took 27m 38s in all.

```bash
cargo test --release -p pk-cli --test buckets the_gate -- --ignored --nocapture
```

| Street | Hands | Buckets | Iterations | Mean distance to a centre | 16 threads | 8 threads | Peak resident memory | File | Hash, both runs |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| river | 123,156,254 | 200 | 8, converged | 0.00106 of equity | 5.5 s | 8.9 s | 505 MB | 246.3 MB | `6787e8d687caf6f1` |
| flop | 1,286,792 | 200 | 100, not converged | 0.01825 | 1m 18s | 2m 14s | 389 MB | 2.6 MB | `aeaa2ce5f0cdaa3f` |
| turn | 13,960,050 | 200 | 100, not converged | 0.02134 | 8m 30s | 14m 48s | 970 MB | 27.9 MB | `9bce939f311ec53b` |

The mean distance is the earth mover's distance from a hand's histogram, or on the river its equity, to its bucket's centre, weighted by the hands as dealt. A build of each street earlier the same day, on 16 threads with the same parameters, wrote the same three hashes. The flop and the turn stop at the cap of 100 iterations with 655 and 29,977 hands still moving in the last, while the mean distance had stopped changing at the fifth decimal (for the turn, from iteration 98 on). The turn's time is almost all k-means: 12 s for its histograms, 17 s to seed and about 4.9 s an iteration.

### The spot checks

On the same run's files, every hand of each board read with its bucket and its exact mean equity against a random hand. Buckets are numbered from the weakest, 0 to 199.

| Board | Hands | Buckets | Equity |
| --- | --- | --- | --- |
| flop Ks7d2c | the nine sets: KK, 77, 22 | all 199 | 0.967 to 0.983 |
| flop Ks7d2c | two pair, K7 and K2, all 18 combos | 198 | 0.928 to 0.947 |
| flop Ks7d2c | bottom two pair, 72, all 9 combos | 195 | 0.887 to 0.892 |
| flop Ks7d2c | overpair AA and top pair top kicker AK, all 18 combos | 194 | 0.887 to 0.903 |
| turn Ks7d2c9h | the sets KK, 99, 77 | 199 | 0.974 to 0.983 |
| turn Ks7d2c9h | the set 22 | 198 | 0.970 |
| river Ks7d2c9h3s | the sets 22, 33, 77, 99, KK | 196, 197, 198, 198, 199 | 0.988 to 1, KK the nuts |
| flop Ks7s2d | the nut flush draws As3s to As9s, no pair | 166 | 0.669 to 0.694 |
| flop Ks7s2d | AsTs, AsJs, AsQs: the draw with overcards and a gutshot | 175 | 0.705 to 0.718 |
| flop Ks7s2d | the 109 made hands without a flush draw at 0.659 to 0.728 | 168, 170, 171, 174, 176, 178 | |
| turn Ks7s2d9h | As3s, As4s, As5s | 110 | 0.525 to 0.528 |
| turn Ks7s2d9h | As6s, As8s | 118 | 0.531 to 0.552 |
| turn Ks7s2d9h | AsTs, AsJs, AsQs | 136 | 0.569 to 0.585 |
| turn Ks7s2d9h | the 62 made hands without a flush draw at 0.515 to 0.595 | 114, 119, 124 | |

The sets share a bucket or adjacent ones on the flop and the turn. On the river, where a bucket is a band of equity, they rise with their rank and the nuts are in the top bucket. Each bucket that holds a nut flush draw holds no other hand of its board without a flush draw, so the draws sit apart from the made hands of the same mean equity, whose histograms are of another shape. The draws split by what else they hold: on the flop the overcards and gutshot of AsTs to AsQs, on the turn their kickers and the straight cards among their outs. The test asserts each of these: sets within one bucket of each other on the flop and the turn, the river's order and its nuts, and no hand without a flush draw in a draw's bucket.


## The preflop tree (#59)

`PreflopTree::build` on each config, under `[profile.test]` (optimized) on one thread, from the node counts test in `pk_game::preflop` and a timing probe removed after. A flop is a line that ends with two or more players to see the flop with chips behind; an all-in is one that runs the board out with no more betting. Configs A to D allow 3 raises, the open the first, and HU 4 (DECISIONS D28); the 8-handed rows were measured on 2026-12-24 for [#102](https://github.com/Ollienel777/poker-solver/issues/102), each build time the best of five.

```bash
cargo test -p pk-game --lib preflop::tests::node_counts_for_every_config
```

| Config | Decisions | Actions | Folds | All-ins | Flops: 2 players | 3 | 4 | 5 | 6 | 7 | 8 | Flops in all | Build |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| HU | 10 | 27 | 9 | 2 | 7 | | | | | | | 7 | 1 ms |
| A | 99,548 | 205,149 | 6,061 | 0 | 21,538 | 32,368 | 27,006 | 13,636 | 4,200 | 736 | 57 | 99,541 | 69 ms |
| B | 99,548 | 205,149 | 6,061 | 0 | 21,538 | 32,368 | 27,006 | 13,636 | 4,200 | 736 | 57 | 99,541 | 79 ms |
| C | 99,604 | 205,285 | 6,086 | 62,172 | 6,676 | 11,327 | 10,713 | 6,126 | 2,128 | 418 | 36 | 37,424 | 71 ms |
| D | 99,604 | 205,285 | 6,086 | 15 | 21,567 | 32,379 | 27,006 | 13,636 | 4,200 | 736 | 57 | 99,581 | 70 ms |

The 8-handed trees are large because every player facing a raise may cold-call, so a line can collect callers in any combination before the next raise reopens the action. Most of their lines that see a flop are 3-way or bigger: 78,003 of A's 99,541. The abstracted game hung a postflop tree of its own under every flop (#60), so these counts, not the preflop tree itself, set the 8-handed memory, until the flops of the same players, pot and stack came to share one (#60 below, DECISIONS D28).

Configs A and B have no all-in, and the same tree node for node, since every size is in big blinds. The cap of three raises ends the betting at the 4-bet, and the largest 4-bet is 2.3 × 14 = 32.2bb, after the SB completes, the BB raises to 3.5bb and the SB 3-bets to 14bb out of position: under the 40% threshold of a 100bb stack, 40bb, and of a 200bb one, 80bb (DECISIONS P97). In D the straddle doubles every size, and only the lines in which both blinds complete, the straddler raises to 9bb over the two of them and a blind 3-bets to 36bb out of position pass its threshold of 79.8bb, 40% of a 199.5bb stack: their 4-bet, 82.8bb, goes all-in, which makes D's 15 all-ins. Config C sees far fewer flops than A: with a 2bb straddle and 4bb of antes, a 4-bet of a 3-bet out of position, 2.3 × 20 = 46bb, passes 40% of a 99.5bb stack and ends as an all-in. C's flops are those of its tree with 4 raises, in which every 5-bet went all-in.

At the 4 raises M7 built (PR [#100](https://github.com/Ollienel777/poker-solver/pull/100)), A, B and D had 13 times as many decisions and C 6 times: 1,292,776 decisions and 767,760 flops in A, 1,292,776 and 1,292,769 in B, 571,659 and 37,424 in C, and 1,292,864 and 571,636 in D, built in 0.34 s to 0.86 s. B had no all-in then either: its 5-bets, at most 2.3 × 32.2 = 74.1bb, were under 80bb, and the cap left fold or call after them.

## The abstracted game (#60)

`solver estimate-preflop --config C` with no bucket files, so at the default of 200 buckets on each street: the preflop tree with an abstract postflop tree under each flop (DECISIONS D27, P99), one tree for all the flops of the same players, pot and stack (D28, P111), counted without building it, and the memory a solve would need by the sizes of the game's types (P102). Each count takes about a second. The 8-handed rows are of the trees with 3 preflop raises (#59 above), measured on 2026-12-25 for [#103](https://github.com/Ollienel777/poker-solver/issues/103); postflop decisions count each distinct tree once.

| Config | Flops | Distinct postflop trees | Postflop decisions | Game nodes | Regrets | Strategy sums | Memory |
| --- | --- | --- | --- | --- | --- | --- | --- |
| HU | 7 | 7 | 1,310 | 3,691 | 652,163 | 4,563 | 2.8 MB |
| A | 99,541 | 531 | 2,617,406 | 6,249,290 | 1,083,431,381 | 34,670,181 | 4.91 GB |
| B | 99,541 | 531 | 10,125,778 | 21,730,178 | 4,092,304,181 | 34,670,181 | 17.68 GB |
| C | 37,424 | 591 | 917,768 | 2,393,983 | 402,261,965 | 34,693,165 | 2.01 GB |
| D | 99,581 | 932 | 2,914,908 | 6,974,221 | 1,203,461,165 | 34,693,165 | 5.43 GB |

Regrets are 4 bytes each and strategy sums 8, and the regrets are 80% (C) to 93% (B) of every 8-handed game. Heads-up, the game is small enough that the solve is bound by time, not memory, and it is the same game as before trees were shared, since no two of its flops share one. A, C and D fit under the local limit of 10 GB; B, at 1.8 times it, does not, for M9 to settle (D28): its preflop tree is A's, with no all-in before the flop, and its 200bb stacks leave room for more postflop bets, nearly four times A's postflop decisions in the same 531 trees. The preflop rows alone, 169 classes for each of about 205,000 actions, an `i32` regret and an `f64` strategy sum each, are 0.42 GB of every 8-handed game. Fewer buckets on the turn and river, a smaller abstract tree, cold calls cut from the preflop tree and 16-bit regrets remain, if B is to be solved locally.

With a postflop tree of its own under every flop, measured on 2026-12-24 for [#102](https://github.com/Ollienel777/poker-solver/issues/102) on the same preflop trees, the games were 14 (A), 24 (B), 6.3 (C) and 11.5 (D) times as large:

| Config | Postflop decisions | Game nodes | Regrets | Memory |
| --- | --- | --- | --- | --- |
| A | 39,900,826 | 98,130,909 | 16,044,189,781 | 68.92 GB |
| B | 252,093,662 | 581,190,823 | 101,095,263,381 | 431.80 GB |
| C | 7,149,732 | 19,770,490 | 2,898,292,365 | 12.74 GB |
| D | 36,024,520 | 89,572,731 | 14,482,578,765 | 62.27 GB |

At the 4 preflop raises M7 built, also with a tree under every flop, the games needed 186.52 GB (A), 644.23 GB (B), 14.87 GB (C) and 149.87 GB (D), 1.5 to 64 times the limit, with 977, 1,370, 591 and 1,505 distinct postflop trees. The games shrank less than their flops did, because the lines the cap removed have the largest pots, and so the smallest postflop trees: in A it removed 87% of the flops and 62% of the postflop decisions, about 97 decisions a flop against the 401 a flop it kept. A's game is 2.7 times smaller, D's 2.4 times and B's 1.5 times, and C's, whose flops it left alone, 14% smaller.

## The preflop solver (#61)

`solver solve-preflop --config hu --categories`, the heads-up game on hand categories (9 buckets a street, 33,705 regrets), in release, on 2026-12-02. An iteration is two strategy passes and two regret passes, each on its own deal.

| Threads | Iterations | Time | Iterations a second |
| --- | --- | --- | --- |
| 1 | 2,000,000 | 25.0 s | 79,900 |
| 16 | 20,000,000 | 28.0 s | 714,000, falling from 786,000 in the first 5 million |

Sixteen threads run about nine times as fast as one: the 7730U has 8 cores, and the regrets are shared without locks. The speed on the 200-bucket files, whose river table is 246 MB read at random, is the gate's to measure (#65).

The push-or-fold test (DECISIONS P108), `cargo test --release -p pk-preflop --test push_fold -- --ignored --nocapture`, on 16 threads:

| Step | Time | Result |
| --- | --- | --- |
| all-in equities of every pair of classes over 134,459 boards | 69 s | AA against KK 0.82 |
| tabular CFR on the matrix game, 2,000 iterations | 115 s | 2e-6 chips a hand from the equilibrium |
| the preflop solver, 10 million iterations | 6 s | 0.068 chips, 0.68 mbb a hand |
| 30 million | 18 s | 0.026 chips |
| 100 million | 58 s | 0.0085 chips, 0.085 mbb a hand |

At 100 million iterations the button moves in with 57.9% of hands and the big blind calls with 37.4%, close to the 58% and 37% usually quoted for heads-up push-or-fold at 10bb. The test itself now runs 500 iterations of tabular CFR and 30 million of the solver: 81 s on 2026-12-02, the solver 0.025 chips (0.25 mbb) a hand from the equilibrium, the button moving in with 58.1% and the big blind calling 37.7%.

## A preflop iteration (#111)

`crates/preflop/benches/iteration.rs` times one iteration of the preflop solver on one thread, every seat's strategy pass and regret pass, as `Solver::run` runs it, from a solver 5,000 iterations in with no discounting; and `Deal::draw`, the deal each pass starts from. The games are heads-up on `configs/hu.toml` and 3-handed on config A at 3 seats (SB, BB and BTN, 100bb, its rake), each on hand categories, which need no files, and on M6's bucket files when `buckets/` holds them; without them the bucket-file benchmarks are skipped with a printed note. The deal is timed at 2, 3 and 8 seats in four ways: with no abstraction, as a strategy pass deals; with an abstraction that puts every hand in bucket 0, so that the deal adds each seat's hand rank and looks nothing up ("ranks only"); with hand categories; and with the bucket files, as a regret pass deals on a real solve.

```bash
cargo bench -p pk-preflop --bench iteration
cargo bench -p pk-preflop --bench iteration -- deal
```

**Not the dev machine.** These numbers were measured on 2026-12-25 in a Linux cloud VM: an Intel Xeon at 2.30 GHz, 4 cores with one thread each, 15.7 GB of RAM, Linux 6.18, Rust 1.101.0, the bench profile (the release profile: fat LTO, one codegen unit). They are not comparable with the rest of this file, measured on the 7730U laptop. The solver's code is that of `main` at `8ab16c4`, with `Deal` and `Deal::draw` made `#[doc(hidden)] pub` for the bench and nothing else changed. The bucket files were built in the same VM with `solver build-buckets` and M6's defaults, to M6's three hashes (river `6787e8d687caf6f1` in 8.2 s, flop `aeaa2ce5f0cdaa3f` in 1m 34s, turn `9bce939f311ec53b` in 10m 17s, on 4 threads). The VM moves between runs as the laptop does, by up to a third on a deal in the table below, so the whole bench ran three times back to back: each cell is criterion's estimate in the three runs, lowest first.

| Benchmark | Heads-up | 3-handed | 8 seats |
| --- | --- | --- | --- |
| one iteration, hand categories | 4.55, 4.63, 4.68 µs | 7.44, 7.54, 7.73 µs | |
| one iteration, bucket files | 7.78, 7.95, 8.05 µs | 13.49, 13.84, 14.87 µs | |
| `Deal::draw`, no abstraction | 104, 104, 127 ns | 112, 113, 148 ns | 157, 171, 178 ns |
| `Deal::draw`, ranks only | 262, 263, 274 ns | 346, 438, 464 ns | 743, 744, 829 ns |
| `Deal::draw`, hand categories | 644, 645, 801 ns | 912, 947, 997 ns | 2.23, 2.24, 2.80 µs |
| `Deal::draw`, bucket files | 1.60, 1.71, 1.77 µs | 2.39, 2.59, 2.72 µs | 6.46, 6.68, 7.46 µs |

An iteration on the bucket files draws one regret-pass deal a seat, so its bucket lookups cost the seats times the difference between the bucket files' deal and ranks only: heads-up 2 × (1.71 − 0.26) = 2.9 µs of a 7.95 µs iteration, **about 36%** (34% by the minima), and 3-handed 3 × (2.59 − 0.44) = 6.5 µs of 13.84 µs, **about 47%** (45% by the minima). The hand ranks, which a showdown needs, add about 0.3 µs heads-up and 0.7 to 1.0 µs 3-handed, 4 to 7%. At 8 seats the lookups come to 8 × (6.68 − 0.74) = 48 µs an iteration, close to the 50 µs the review of PR #100 estimated from the indexer's speed. The share is a subtraction of benchmarks run apart: inside the solve the lookups share the cache with the regrets, which may make them dearer or cheaper than here. Hand categories evaluate each street's cards instead of indexing them and reading a table, which costs less, so they are no guide to a real solve's cost.

So the lookups are worth looking up lazily, as their own ticket. A regret pass looks up every seat's flop, turn and river bucket, while it reads only the buckets of the seats still in on the streets its walk reaches: the traversing seat walks every action, so most passes reach a flop, but a seat folded on every sampled line, or a street no line reaches, is looked up for nothing, and at 8 seats most seats fold before the flop. How many of the lookups a pass reads is what that ticket would count first; it is not measured here.

That ticket was [#125](https://github.com/Ollienel777/poker-solver/issues/125), below. Since it, a deal looks a bucket up only when the walk reads it, so the bench's `deal/…, bucket files` and `deal/…, categories` rows no longer time any lookup, and the subtraction above is made with the rows marked "every bucket read", which draw a deal and then read every seat's bucket on every street, as the deal did when these numbers were taken.

## Lazy bucket lookups (#125)

**What a regret pass reads.** `cargo test --release -p pk-preflop count_the_buckets -- --ignored --nocapture`, on `main` at `60a1898` with only a test-only record of the buckets `Deal::row` reads added, before any change to the lookups. Config A at its 8 seats on M6's bucket files (200 a street, built in the same VM to M6's three hashes), with the strategy pass every 10,000 iterations and the default epochs. The solve was warmed up on 4 threads; at each point its state was frozen, and the regret passes of 10,000 iterations, 80,000 passes on 1 thread, each on its own deal, counted the distinct (seat, street) buckets their walk read:

| Warm-up | Buckets read a pass, of 24 | Unread | Passes that read none |
| --- | --- | --- | --- |
| none, every strategy uniform | 10.85 | 54.8% | 0.1% |
| 200,000 iterations | 9.11 | 62.1% | 4.4% |
| 2,000,000 iterations | 6.48 | 73.0% | 17.7% |

The share unread grows as the strategies learn to fold. The traversing seat reads the most, since it walks every action: at 2 million, the SB's flop bucket was read on 46% of passes and the BB's on 60%, the other six seats' on 19% to 35%, and every seat's river bucket on 16% to 41%. On hand categories the uniform start gives the same 10.85, since the walk then does not depend on the buckets; after 200,000 iterations it was 10.83.

**Before and after**, measured on 2026-12-28 in a Linux cloud VM: an Intel Xeon at 2.10 GHz, 4 cores, 15.7 GB, Rust 1.101.0, the release and bench profiles. Before is `main` at `60a1898` with the count's test-only record, which compiles out of these builds; after is the lazy lookup. Not the laptop's numbers, and not the VM of #111 above, which ran at 2.30 GHz.

`solver solve-preflop --config a --seed 1 --strategy-interval 10000`, config A at 8 seats on the bucket files, from the start:

| Run | Before | After | Faster |
| --- | --- | --- | --- |
| 1 thread, 300,000 iterations, twice (the second time after first) | 38.64 s, 38.08 s: 7,764 and 7,877 a second | 28.34 s, 31.21 s: 10,585 and 9,613 a second | 1.29× by the means |
| 4 threads, 1,500,000 iterations, one discount | 44.45 s, 33,744 a second | 33.37 s, 44,954 a second | 1.33× |

The 1-thread runs wrote a checkpoint and its strategy file at 300,000 iterations. Before and after, the checkpoints are the same bytes but for the 8 that record the seconds the solve ran (the body hash `eaa7241aa8e6e31b` in both), and the strategy files are the same bytes. These are the first 300,000 iterations, where a pass still reads 9 or 10 of its 24 buckets; later in a run it reads fewer, so the gain there should be larger, up to the bound of #68.

`cargo bench -p pk-preflop --bench iteration`, run twice for each build, alternately, before first; each cell is criterion's estimate in the two runs:

| Benchmark | Before | After |
| --- | --- | --- |
| one iteration, heads-up, hand categories | 5.41, 5.17 µs | 5.41, 5.45 µs |
| one iteration, heads-up, bucket files | 8.80, 9.12 µs | 8.45, 9.40 µs |
| one iteration, 3-handed, hand categories | 8.89, 7.89 µs | 7.72, 7.63 µs |
| one iteration, 3-handed, bucket files | 15.06, 15.52 µs | 12.09, 12.58 µs |
| `Deal::draw` at 8 seats, ranks only | 835, 727 ns | 718, 916 ns |
| `Deal::draw` at 8 seats, bucket files | 6.51, 6.88 µs, every bucket looked up | 0.83, 0.79 µs, none |
| the same, every bucket read | | 6.36, 7.22 µs |

Heads-up a pass reads most of its 6 buckets, and the iteration does not change beyond the VM's noise; 3-handed it is about 19% faster. The bench has no 8-seat iteration, which is what the config A runs are for. The "every bucket read" row costs what the eager deal did, so the memo itself adds little.

## The runs of the M7 gate

The M7 gate ([#65](https://github.com/Ollienel777/poker-solver/issues/65)) asks for plausible heads-up ranges against a chart recorded by hand, within the tolerance written on the issue before the run (5 points on the button's opening and the big blind's defending frequencies); checkpoints that resume after a kill; and the memory and time per iteration, extrapolated to 8 players. The chart ([#64](https://github.com/Ollienel777/poker-solver/issues/64)) is not recorded yet, so the first part waits on it; these are the runs it will be read from.

### Heads-up, two seeds

`configs/hu.toml` on the 200-bucket files, rebuilt for the run with M6's defaults to M6's three hashes (river `6787e8d687caf6f1` in 8.1 s, flop `aeaa2ce5f0cdaa3f` in 3m 05s and turn `9bce939f311ec53b` in 12m 54s, both slowed by a test suite running alongside). 500 million iterations each, on 16 threads, with the default epochs (a million iterations, the first 40 discounted) and a checkpoint every 50 million, on 2026-12-02:

```bash
target/release/solver solve-preflop --config hu --iterations 500000000 --report-every 50000000 --checkpoint-every 50000000 --seed 1 --checkpoint-dir runs/gate-hu-seed1
```

| | Seed 1 | Seed 2 |
| --- | --- | --- |
| Time | 10m 33s, 789,500 iterations a second | 10m 30s, 793,300 a second |
| Peak resident memory | 296.5 MB, the bucket files' mapped pages included | 296.1 MB |
| Strategy change, 50 to 100 million | 0.1395 | |
| 200 to 250 million | 0.0343 | |
| 450 to 500 million | 0.0173 | 0.0141 |
| Button at the root: fold, limp, raise to 2.5bb | 6.16%, 35.74%, 58.10% | 6.13%, 36.19%, 57.68% |
| Big blind against the open: fold, call, 3-bet to 10bb | 29.97%, 51.93%, 18.10% | 29.38%, 52.40%, 18.21% |
| Big blind against a limp: check, raise to 3.5bb | 59.03%, 40.97% | 58.90%, 41.10% |

The change is `pk_preflop::distance` between successive strategy files (DECISIONS P110); it falls roughly as one over the iterations, and flattens near 0.015 a step by 500 million. Between the two seeds at 500 million the distance is 0.1621, 53% of it at the root and 25% at the big blind's answer to the open: classes that are close to indifferent between limping and raising, or calling and 3-betting, settle differently from run to run, while every frequency over the range agrees within 0.6 of a point. The button opens 93.8% of hands (93.9% with seed 2), and the big blind defends 70.0% of the time against the open (70.6%). The chart will say how close that is.

### Resuming after a kill

`cargo test --release -p pk-cli --test preflop a_multithreaded -- --ignored --nocapture`, on 2026-12-02: `solve-preflop` on 8 threads on hand categories, killed with no warning once its checkpoint at 6 million iterations was written, resumed to 10 million. The resume read the checkpoint at 6,000,000 iterations; the strategy moved 0.2563 between 2 and 4 million and 0.0849 between 8 and 10 million; and the root's average strategy ended 0.3841 from an unbroken run's, when two unbroken runs were 0.3486 apart. On one thread, the fast suite's test holds a killed and resumed run to the run straight through, bit for bit.

### What a checkpoint holds in memory

Since the review of PR #100, a checkpoint streams its body: writing reads the solver's cells 64 kB at a time through the hash and zstd, and resuming decodes straight into them (DECISIONS P109). Measured on 2026-12-09 in release with a probe, removed after, on config C's 8-handed game on hand categories, 2.91 GB of regrets and strategy sums, 20,000 iterations in: the process's peak resident memory rose by 3.0 MB while the checkpoint was written, in 9.5 s, and not at all while it was read back, in 8.2 s. Before, writing held both arrays as vectors and the whole body uncompressed, about twice the state again, and reading held the decompressed body and both vectors, all of which the memory estimate left out. The strategy file written beside each checkpoint (P110) then still held the whole preflop average strategy in memory while it was written; heads-up that is a few kilobytes, and at 8 players it was M8's to bound.

### What a strategy file holds in memory

Since [#110](https://github.com/Ollienel777/poker-solver/issues/110), the strategy file beside each checkpoint is written as a stream, a decision at a time from the solver through zstd, and the change since the last checkpoint is read back the same way against the solver (DECISIONS P110). Measured on 2026-12-25 in release, on a 4-core Linux cloud VM, on config C's 8-handed game on hand categories as it now is (99,604 preflop decisions, 610.2 MB by the estimate), 20,000 iterations on 4 threads with a checkpoint every 10,000, the process's resident memory sampled every 20 ms: it stood at 609.5 MB at most before the first checkpoint and rose to 612.4 MB while the first checkpoint and its strategy file were written, 3.0 MB, and to 612.5 MB while the second checkpoint, its strategy file and the change from the first were, 0.1 MB more. The run's peak, which the solve's own peaks set, was 627.2 MB. The difference between the peaks of a whole run and of the same run with `--no-checkpoints` is not a measure of it: in the review of PR #119 the run without checkpoints peaked at 661.1 MB, above the run with them, three times running. The strategy files were 2.8 MB at 10,000 iterations and 4.0 MB at 20,000, beside checkpoints of 10.3 and 11.1 MB; a checkpoint with its strategy file took 3.0 s, and the second, which also read the first strategy back for the change, 6.6 s. The files grow as the strategy leaves the uniform start, so later files of a long run will be larger. For the scale of what streaming avoids: `compare-preflop` on the two files, which loads both whole, peaked at 2.9 GB, about 1.4 GB a strategy; before #110 `solve-preflop` held the last checkpoint's strategy and the new one, and the new one's whole text, outside the estimate. The change it printed, 0.1552, is the distance `compare-preflop` gives on the two files.

### Time and memory at 8 players

These runs are of the trees with 4 preflop raises and a postflop tree under every flop, as M7 built them; since [#102](https://github.com/Ollienel777/poker-solver/issues/102) configs A to D allow 3, since [#103](https://github.com/Ollienel777/poker-solver/issues/103) the flops of the same players, pot and stack share a postflop tree, and the games are as #59 and #60 above count them, 2.01 GB (C) to 17.68 GB (B).

Memory is counted without building the game (#60 above): at 200 buckets a street, 186.5 GB for A, 644.2 GB for B, 14.9 GB for C and 149.9 GB for D, against 2.8 MB heads-up. Only C fits on this machine, and only on the 9 buckets of hand categories, at 3.97 GB resident; it was timed on 16 threads for speed alone, since play in 3+-way pots is checked only in M8 ([#66](https://github.com/Ollienel777/poker-solver/issues/66)):

| Game | Strategy pass | Iterations a second | Per iteration, thread time |
| --- | --- | --- | --- |
| HU, 200 buckets | every iteration | 790,000 | 20 µs, 2 seats |
| C, 8-handed, 9 buckets | every iteration | 216 | 74 ms |
| C, 8-handed, 9 buckets | every 10,000th | 122,000 | 131 µs, 8 seats |

At 8 players a strategy pass that follows every other seat's actions walks much of the 571,659 preflop decisions, about 9 ms a pass, so M8 must run it rarely, as Pluribus does every 10,000 iterations (DECISIONS P105); the regret passes cost about 16 µs a seat. Extrapolated: config A's lines are longer than C's, with more of them multiway, so an A iteration should cost a few times C's, perhaps 30,000 to 60,000 iterations a second on 16 threads, if its 187 GB fit in memory. A billion iterations would then take 5 to 10 hours; memory, not time, is what M8 has to cut first.
