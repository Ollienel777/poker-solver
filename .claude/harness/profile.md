# Harness profile — Ollienel777/poker-solver

A solo repository: the loop may merge what settles (DECISIONS D30).

```harness
repo: Ollienel777/poker-solver
base: main
tracker: github
labels: yes
pr scope: loop-label
merge policy: auto          # a solo repo: ticket N+1 builds on ticket N
wip limit: 4                # cloud jobs carry the builds; this machine runs the orchestrator and #68
round cap: 7
settle rounds: 1
mediums block: yes          # a solver's wrong answer looks plausible: fix mediums before merging
areas: files                # nearly all M8 work is area: preflop; files let tickets that touch different files run together
plan step: on               # a read-only planner names each ticket's files first
self-approve cards: no      # the owner puts loop-ok on tickets
gate: cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
branch: type/NUM-slug
ticket line: Closes #NUM
status: issue
min version: 0.14.2         # the installed plugin; it reads every key here
dispatch: mixed             # implementers, fixers and review rounds run as cloud jobs
cloud environment: env_018crsny6McHqMDeLoo1FZgj   # poker-solver: stable Rust, rustfmt, clippy, crates.io
local only: tag:local-only  # #68 measures this machine, so it stays here
cloud wip limit: 4
cloud repo cap: 4
commit author: Nelson Kang <Nelsonkang7@gmail.com>
```

## The product

A personal-use No-Limit Hold'em cash-game solver in Rust: multiway preflop external-sampling MCCFR over an abstracted game, and an exact heads-up postflop DCFR solver, joined by range files. Its one user studies its strategies, so it must never give a wrong strategy that looks plausible. A solver that converges and is still wrong is the project's first risk, and every milestone ends in a gate whose acceptance tests hold it to known answers: exact toy-game values, exploitability, a reference solver, hand-recorded reference ranges.

## What is valuable here

Correct strategies, then reproducibility, then speed. A defect in the game's rules, its payoffs, its chance nodes, card removal, the regret updates or the averaging silently changes every strategy, so changes there need tests that would fail if they were wrong, often an exact oracle. Determinism matters as much: every random draw is seeded, a postflop solve is the same bit for bit on any thread count, and a one-thread preflop run is the same bit for bit every time. Memory estimates must hold before anything large is allocated. Read `CLAUDE.md` first: its working rules apply to every ticket.

## The gate

`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`, the three steps CI runs. The fast suite takes about 5 minutes on the dev machine; the test profile is optimized (`opt-level = 3`) with debug assertions on. Slow tests are `#[ignore = "slow"]` and run with `cargo test --release -- --ignored`: CI never runs them, so a ticket that changes what a slow test covers runs that test locally and quotes its result in the PR. No services. The toolchain is pinned in `rust-toolchain.toml`.

**Each worktree's gate tests that worktree's code.** Every worktree is its own Cargo workspace: cargo reads the `Cargo.toml` at the worktree's root, resolves every `pk-*` crate by a relative path inside it, and builds into that worktree's own `target/`. Nothing shares a build: the repo has no `.cargo/config.toml`, no cargo config above it sets `target-dir`, and `CARGO_TARGET_DIR` is set in neither the session, the user nor the machine environment (checked on 2026-12-25). Never set `CARGO_TARGET_DIR` for a gate run. Each worktree's first build compiles the dependencies afresh, a few minutes.

## Cloud jobs

Implementers, fixers and review rounds run as Claude Code cloud jobs in the `poker-solver` environment: Linux, as CI is, with stable Rust, rustfmt, clippy and a C compiler installed by its setup script, and network access to crates.io. A job's first build compiles every dependency, a few minutes. Slow tests that enumerate boards or build bucket tables want the dev machine's 16 threads and 16 GB; a ticket whose acceptance needs such a run in full says so, and a job that cannot finish one says what it ran instead. Work labelled `local-only` (#68) runs on the Windows dev machine. The Windows traps below apply to local work only.

## Traps

- **Windows MSVC.** The dev machine is Windows 11 with the MSVC host toolchain. The GNU host fails with a `dlltool` error on proptest and criterion.
- **Path length.** A `CARGO_TARGET_DIR` or worktree under a deep folder (the session scratchpad) breaks the MSVC linker with `LNK1104: cannot open file`. Keep worktrees and target dirs at short paths.
- **Git Bash rewrites `rev:path` arguments.** `git show origin/main:docs/X.md` in Git Bash becomes a Windows path; run such commands in PowerShell or with `MSYS_NO_PATHCONV=1`. Heredocs with apostrophes have also failed in its shell wrapper: write long text to a file with the editor tool instead.
- **Reference data is recorded by hand.** Never scrape or automate reading a commercial solver (`reference/README.md`); hand-recording tickets are `type: manual` and are the owner's.
- **AWS.** No AWS work outside `area: aws` tickets, and nothing launches before the billing alarm exists (#69). The loop builds no AWS ticket.
- **No AGPL code.** postflop-solver and TexasSolver are only ever run as external binaries; algorithms are implemented from papers, cited in doc comments.
- **No branch on straddle or ante** in solver code: they are forced bets in `GameConfig`.
- **Decisions.** A design choice that changes goes in `docs/DECISIONS.md` in the same PR; an open question that blocks the work is a decision for the owner, not a guess.
- **Only `pk-cli` prints.** Library crates report progress through callbacks.
- **Bucket files** are built by `solver build-buckets` into `buckets/` (gitignored): about 6 s for the river, 1m 20s for the flop and 8m 30s for the turn on 16 threads.
