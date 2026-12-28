//! External-sampling Monte Carlo CFR over the abstracted game.
//!
//! [`Solver`] runs the algorithm of `pk_cfr::mccfr`, validated on Kuhn and Leduc poker in M2,
//! over the dense rows of a [`Game`], with integer regrets and linear weighting in epochs as
//! `pk_cfr::integer` describes (DECISIONS P103 to P107). It follows Lanctot et al., *Monte Carlo
//! Sampling for Regret Minimization in Extensive Games* (NIPS 2009), for the regrets, and
//! Pluribus (Brown and Sandholm, Science 2019) for the average strategy and the storage.
//!
//! # One iteration
//!
//! Iterations are numbered from `t = 1`, and every regret and strategy sum starts at zero.
//! Iteration `t` takes the seats in order, seat 0 first, and for each seat `p`:
//!
//! 1. **Strategy pass**, on iterations that are a multiple of `strategy_interval` only. It
//!    deals a hand ([below](#random-numbers)), then walks the game from the root:
//!    - at a terminal, and at the node that deals the flop, it stops, since only the preflop
//!      strategy is averaged (DECISIONS P6);
//!    - at a decision of seat `p`, it adds the current strategy of `p`'s class to that row's
//!      strategy sums, draws one action from that strategy and follows it;
//!    - at a decision of another seat, it follows every action, in order.
//! 2. **Regret pass.** It deals another hand, then walks the game from the root, returning the
//!    sampled value `v` for seat `p`:
//!    - at a terminal, `v` is `p`'s payoff ([`Game::payoff`]); at the end of a postflop tree, its
//!      payoff at the end of the line the walk came by ([`Line::terminal`]);
//!    - at a chance node, the hand already holds the street's cards, and `v` is the child's; the
//!      node that deals the flop also gives the walk its line, which it keeps below;
//!    - a decision is played by its actor's seat: before the flop the actor is the seat, and
//!      after it a player of the shared postflop tree, the seat [`Line::seat`] gives;
//!    - at a decision of another seat, it draws one action from that seat's current strategy for
//!      its class before the flop or its bucket after it, and `v` is that child's;
//!    - at a decision of seat `p`, it walks every action `a`, in order, then
//!      `v = Σ_a σ(a) · v(a)`, and sets `v(a) − v` aside for each action's regret.
//!
//!    Once the walk is back at the root, it adds each regret set aside to its row, in the order
//!    they were set aside ([`pk_cfr::integer::add_regret`]).
//!
//! The *current strategy* of a row is regret matching on its regrets as they stand
//! ([`pk_cfr::integer::regret_matching`]). A pass can reach a row of a shared postflop tree on
//! more than one line, and the row may be seat `p`'s on one line and another seat's on the
//! next, so the pass adds its regrets only at its end: every row is played at the strategy it
//! had when the pass began, on every line, and its regrets are the sum over those lines, as CFR
//! takes an information set of a game with imperfect recall (Lanctot et al., *No-Regret
//! Learning in Extensive-Form Games with Imperfect Recall*, ICML 2012; DECISIONS P112). Before
//! the flop a row is reached at most once, since a preflop node is one public line and the hand
//! is fixed. Why these passes give unbiased
//! regrets and an average weighted by each seat's own reach is argued in `pk_cfr::mccfr`
//! (DECISIONS P19).
//!
//! # Epochs
//!
//! After iteration `t`, if `t` is a multiple of `discount_every` and `k = t / discount_every` is
//! at most `discount_epochs`, every regret and every strategy sum is multiplied by
//! `k / (k + 1)` (DECISIONS P104).
//!
//! # Random numbers
//!
//! Every draw of iteration `t` comes from a `ChaCha8Rng` seeded by `seed_from_u64(seed)` and
//! set to stream `t` at word 0, so an iteration's draws depend on the seed and `t` alone: not on
//! the thread that runs it, nor on what ran before. A checkpoint therefore needs no generator
//! state (DECISIONS P107). Within an iteration the draws come in the order the passes above
//! make them: for each seat, the strategy pass's deal and then its draws, depth first, then the
//! regret pass's deal and then its draws.
//!
//! - **A deal** is `2 × seats + 5` cards from a partial Fisher-Yates shuffle of the 52 cards
//!   in index order: card `i` swaps with card `i + uniform(52 − i)`, where `uniform(n)` is the
//!   high 64 bits of `x · n` for one `next_u64` value `x`, whose bias is under `n / 2^64`. Seat
//!   `s` holds cards `2s` and `2s + 1`, and the board is the last five, in order.
//! - **A draw from a strategy** takes one `next_u64` value `x`, as `pk_cfr::mccfr` does:
//!   `u = (x >> 11) · 2^-53`, and the action is the first whose running sum of probabilities is
//!   above `u`, or the last with a positive probability if rounding leaves the sum short.
//!
//! # Threads
//!
//! On one thread the iterations run in order on the calling thread, and a run is the same bit
//! for bit every time. On more, the threads take iterations from a shared counter and read and
//! write the shared rows with relaxed atomic loads and stores, without locks, as Hogwild! (Recht
//! et al., NIPS 2011) and Pluribus do: two threads may update a row at once and one update may
//! be lost, and a pass may read a row that another thread's pass has just updated, so the result
//! depends on timing. Each thread keeps its own regrets set aside. Every thread finishes before
//! an epoch's discount and before [`Solver::run`] returns.

use std::cell::Cell;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::time::Instant;

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};
use thiserror::Error;

use pk_cfr::integer::{add_regret, epoch_factor, regret_matching, scale_regret};
use pk_core::{Card, CardSet, Combo, HandClass, HandRank, NUM_CARDS, evaluate};
use pk_game::Street;

use crate::abstraction::{CardAbstraction, street_index, union};
use crate::game::{Decision, Game, Line, MAX_SEATS, Node, Round};

/// The regrets a regret pass sets aside, each an entry of the regrets and what to add to it, in
/// the order the walk set them aside.
type Pending = Vec<(usize, f64)>;

/// The most actions a decision has: fold, call and a raise before the flop; check or fold and
/// call, with a bet or raise and all-in, after it.
pub const MAX_ACTIONS: usize = 8;

/// How a solve weighs and samples, fixed for the whole run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SolveParams {
    /// The seed of every draw.
    pub seed: u64,
    /// Iterations in an epoch.
    pub discount_every: u64,
    /// Epochs whose end discounts; after the last, the sums are plain.
    pub discount_epochs: u64,
    /// The strategy pass runs on every iteration that is a multiple of this.
    pub strategy_interval: u64,
}

impl Default for SolveParams {
    /// Seed 1; epochs of a million iterations, the first 40 discounted; the strategy pass on
    /// every iteration (DECISIONS P104, P105).
    fn default() -> SolveParams {
        SolveParams {
            seed: 1,
            discount_every: 1_000_000,
            discount_epochs: 40,
            strategy_interval: 1,
        }
    }
}

/// Why a solve did not start.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SolveError {
    #[error(
        "the game was built with {game:?} buckets on the flop, turn and river, and the card \
         abstraction has {abstraction:?}"
    )]
    Buckets {
        game: [usize; 3],
        abstraction: [usize; 3],
    },
    #[error("`{field}` is 0; it must be at least 1")]
    Zero { field: &'static str },
    #[error("a decision has {actions} actions, more than the {MAX_ACTIONS} the solver allows")]
    TooManyActions { actions: usize },
}

/// Every card of one hand, and what each seat knows and holds.
///
/// A seat's bucket on a street is looked up the first time the walk reads it, by
/// [`Deal::row`], and kept for the rest of the deal: a regret pass reads only the buckets of
/// the seats still in on the streets its walk reaches, at 8 seats fewer than half of them
/// (#125, DECISIONS P114). The lookup takes no random draw, and the bucket is a function of
/// the cards the deal already holds, so when it is looked up changes nothing.
///
/// Public, and hidden from the docs, only so that `benches/iteration.rs` can time
/// [`Deal::draw`]; its fields stay private, and nothing outside the crate should use it.
#[doc(hidden)]
#[derive(Clone)]
pub struct Deal<'a> {
    /// The seats dealt in.
    seats: usize,
    /// Each seat's hand class, its row before the flop.
    classes: [u16; MAX_SEATS],
    /// Each seat's two cards.
    holes: [CardSet; MAX_SEATS],
    /// The board on the flop, the turn and the river.
    boards: [CardSet; 3],
    /// Each seat's best five of seven cards.
    ranks: [HandRank; MAX_SEATS],
    /// What the buckets are looked up in, `None` for a deal that reads none.
    abstraction: Option<&'a dyn CardAbstraction>,
    /// Each seat's bucket on the flop, the turn and the river, where [`Deal::looked_up`] has
    /// its bit.
    buckets: [[Cell<u16>; 3]; MAX_SEATS],
    /// The buckets looked up so far: bit `3 × seat + street`, the streets numbered as
    /// [`street_index`] numbers them. Every bucket value is a real bucket, up to
    /// `MAX_CLUSTERS - 1 = 65535`, so the mask, not a value, says which are filled in.
    looked_up: Cell<u32>,
}

/// A whole number below `n`: the high 64 bits of `x · n`.
fn uniform(rng: &mut ChaCha8Rng, n: usize) -> usize {
    ((u128::from(rng.next_u64()) * n as u128) >> 64) as usize
}

impl<'a> Deal<'a> {
    /// Deals a hand to each of `seats` seats and a board. Without an abstraction, only the
    /// classes are filled in, which is all a strategy pass reads; with one, the hand ranks too,
    /// and the buckets are looked up as [`Deal::row`] reads them.
    #[doc(hidden)]
    pub fn draw(
        rng: &mut ChaCha8Rng,
        seats: usize,
        abstraction: Option<&'a dyn CardAbstraction>,
    ) -> Deal<'a> {
        let mut deck: [u8; NUM_CARDS] = std::array::from_fn(|i| i as u8);
        let cards = 2 * seats + 5;
        for i in 0..cards {
            let j = i + uniform(rng, NUM_CARDS - i);
            deck.swap(i, j);
        }
        let card = |i: usize| Card::from_index(deck[i] as usize);
        let board: [Card; 5] = std::array::from_fn(|i| card(2 * seats + i));
        let mut boards = [CardSet::EMPTY; 3];
        let mut set = CardSet::EMPTY;
        for (i, &c) in board.iter().enumerate() {
            set = union(set, CardSet::single(c));
            if i >= 2 {
                boards[i - 2] = set;
            }
        }
        // Seats past the table's hold the board's own rank, which nothing reads.
        let mut deal = Deal {
            seats,
            classes: [0; MAX_SEATS],
            holes: [CardSet::EMPTY; MAX_SEATS],
            boards,
            ranks: [evaluate(boards[2]); MAX_SEATS],
            abstraction,
            buckets: Default::default(),
            looked_up: Cell::new(0),
        };
        for seat in 0..seats {
            let (a, b) = (card(2 * seat), card(2 * seat + 1));
            deal.classes[seat] = HandClass::of(Combo::new(a, b)).index() as u16;
            if abstraction.is_some() {
                let hole = union(CardSet::single(a), CardSet::single(b));
                deal.holes[seat] = hole;
                deal.ranks[seat] = evaluate(union(hole, boards[2]));
            }
        }
        deal
    }

    /// The row `seat` plays at a decision: its class before the flop, its bucket after.
    fn row(&self, decision: &Decision, seat: usize) -> usize {
        match decision.round.street() {
            None => self.classes[seat] as usize,
            Some(street) => {
                #[cfg(test)]
                BUCKET_READS.with(|reads| {
                    reads.set(reads.get() | 1 << (3 * seat + street_index(street)));
                });
                self.bucket(street, seat) as usize
            }
        }
    }

    /// The bucket of `seat` on `street`, looked up the first time it is asked for. Panics on a
    /// deal drawn without an abstraction.
    fn bucket(&self, street: Street, seat: usize) -> u16 {
        debug_assert!(seat < self.seats);
        let s = street_index(street);
        let bit = 1u32 << (3 * seat + s);
        let looked_up = self.looked_up.get();
        if looked_up & bit != 0 {
            return self.buckets[seat][s].get();
        }
        let abstraction = self
            .abstraction
            .expect("a deal drawn without an abstraction has no buckets to read after the flop");
        let bucket = abstraction.bucket(street, self.holes[seat], self.boards[s]);
        self.buckets[seat][s].set(bucket);
        self.looked_up.set(looked_up | bit);
        bucket
    }

    /// Looks up every seat's bucket on every street not looked up yet, as the deal did before
    /// the lookups were lazy, and returns their sum. For the benchmark that keeps the eager
    /// lookups' cost in view, and for the tests that compare the two.
    #[doc(hidden)]
    pub fn look_up_every_bucket(&self) -> u32 {
        let mut sum = 0;
        for seat in 0..self.seats {
            for street in Street::ALL {
                sum += u32::from(self.bucket(street, seat));
            }
        }
        sum
    }
}

#[cfg(test)]
thread_local! {
    /// The buckets [`Deal::row`] has read on this thread since a test last cleared it: bit
    /// `3 × seat + street`, the streets numbered as [`street_index`] numbers them. For the
    /// tests that count which of a deal's buckets a regret pass reads (#125).
    pub(crate) static BUCKET_READS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// An action drawn from `strategy` with one `next_u64` value, as `pk_cfr::mccfr` draws.
fn sample(rng: &mut ChaCha8Rng, strategy: &[f64]) -> usize {
    let u = (rng.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
    let mut sum = 0.0;
    for (action, &probability) in strategy.iter().enumerate() {
        sum += probability;
        if u < sum {
            return action;
        }
    }
    strategy
        .iter()
        .rposition(|&probability| probability > 0.0)
        .expect("a strategy has an action with positive probability")
}

/// The solver's state: the regrets and strategy sums of every row, and how many iterations
/// have run.
pub struct Solver<'a> {
    game: &'a Game,
    abstraction: &'a dyn CardAbstraction,
    params: SolveParams,
    regrets: Vec<AtomicI32>,
    strategy: Vec<AtomicU64>,
    iterations: u64,
    /// The generator at word 0 of stream 0, cloned for each iteration.
    base: ChaCha8Rng,
}

impl<'a> Solver<'a> {
    /// A solver at iteration 0, every regret and strategy sum zero. Fails if the game's bucket
    /// counts are not the abstraction's, or a parameter is zero.
    pub fn new(
        game: &'a Game,
        abstraction: &'a dyn CardAbstraction,
        params: SolveParams,
    ) -> Result<Solver<'a>, SolveError> {
        let counts = Street::ALL.map(|street| abstraction.buckets(street));
        if counts != game.buckets() {
            return Err(SolveError::Buckets {
                game: game.buckets(),
                abstraction: counts,
            });
        }
        if params.discount_every == 0 {
            return Err(SolveError::Zero {
                field: "discount_every",
            });
        }
        if params.strategy_interval == 0 {
            return Err(SolveError::Zero {
                field: "strategy_interval",
            });
        }
        if let Some(actions) = game.nodes().iter().find_map(|node| match node {
            Node::Decision(d) if d.actions as usize > MAX_ACTIONS => Some(d.actions as usize),
            _ => None,
        }) {
            return Err(SolveError::TooManyActions { actions });
        }
        Ok(Solver {
            game,
            abstraction,
            params,
            regrets: (0..game.regrets_len()).map(|_| AtomicI32::new(0)).collect(),
            strategy: (0..game.strategy_len())
                .map(|_| AtomicU64::new(0f64.to_bits()))
                .collect(),
            iterations: 0,
            base: ChaCha8Rng::seed_from_u64(params.seed),
        })
    }

    pub fn game(&self) -> &Game {
        self.game
    }

    pub fn params(&self) -> SolveParams {
        self.params
    }

    /// The iterations run so far.
    pub fn iterations(&self) -> u64 {
        self.iterations
    }

    /// Runs `iterations` more iterations on `threads` threads, applying each epoch's discount
    /// as it ends.
    pub fn run(&mut self, iterations: u64, threads: usize) {
        self.run_until(iterations, threads, None);
    }

    /// Runs `iterations` more iterations on `threads` threads, as [`Solver::run`] does, but
    /// stops early once `deadline` has passed: no iteration starts after it, and every one that
    /// started finishes. Returns the iterations run, which [`Solver::iterations`] has counted.
    ///
    /// The iterations run are always the next ones in order, so a run stopped by a deadline
    /// and carried on is the run in one, bit for bit on one thread.
    pub fn run_until(&mut self, iterations: u64, threads: usize, deadline: Option<Instant>) -> u64 {
        let start = self.iterations;
        let end = start + iterations;
        while self.iterations < end {
            let every = self.params.discount_every;
            let epoch = self.iterations / every + 1;
            let mut stop = end;
            if epoch <= self.params.discount_epochs {
                stop = stop.min(epoch * every);
            }
            let reached = self.run_span(self.iterations + 1, stop, threads.max(1), deadline);
            self.iterations = reached;
            if reached.is_multiple_of(every)
                && reached / every <= self.params.discount_epochs
                && reached == stop
            {
                self.discount(epoch_factor(reached / every));
            }
            if reached < stop {
                break;
            }
        }
        self.iterations - start
    }

    /// Runs iterations `first..=last`, or, once `deadline` has passed, no more; returns the
    /// last iteration run, `first - 1` if none. The iterations run are `first` up to it.
    fn run_span(&self, first: u64, last: u64, threads: usize, deadline: Option<Instant>) -> u64 {
        let past = || deadline.is_some_and(|deadline| Instant::now() >= deadline);
        if threads == 1 {
            let mut pending = Pending::new();
            for t in first..=last {
                if past() {
                    return t - 1;
                }
                self.iteration(t, &mut pending);
            }
            return last;
        }
        // Iterations are claimed in order from the counter, and a claimed one always runs, so
        // the iterations run are `first` up to the last one claimed.
        let next = AtomicU64::new(first);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    let mut pending = Pending::new();
                    while !past() {
                        let t = next.fetch_add(1, Ordering::Relaxed);
                        if t > last {
                            break;
                        }
                        self.iteration(t, &mut pending);
                    }
                });
            }
        });
        (next.load(Ordering::Relaxed) - 1).min(last)
    }

    /// Multiplies every regret and strategy sum by `factor`.
    fn discount(&self, factor: f64) {
        for regret in &self.regrets {
            let value = regret.load(Ordering::Relaxed);
            regret.store(scale_regret(value, factor), Ordering::Relaxed);
        }
        for sum in &self.strategy {
            let value = f64::from_bits(sum.load(Ordering::Relaxed));
            sum.store((value * factor).to_bits(), Ordering::Relaxed);
        }
    }

    /// Iteration `t`, with `pending` to set the regrets of each regret pass aside in, empty.
    fn iteration(&self, t: u64, pending: &mut Pending) {
        let mut rng = self.base.clone();
        rng.set_stream(t);
        rng.set_word_pos(0);
        let seats = self.game.seats();
        for seat in 0..seats {
            if t.is_multiple_of(self.params.strategy_interval) {
                let deal = Deal::draw(&mut rng, seats, None);
                self.strategy_walk(Game::ROOT, seat, &deal, &mut rng);
            }
            let deal = Deal::draw(&mut rng, seats, Some(self.abstraction));
            self.regret_walk(Game::ROOT, seat, None, &deal, &mut rng, pending);
            self.add_pending(pending);
        }
    }

    /// Adds each regret set aside to its entry, in order, and empties `pending`.
    fn add_pending(&self, pending: &mut Pending) {
        for (entry, regret) in pending.drain(..) {
            let cell = &self.regrets[entry];
            cell.store(
                add_regret(cell.load(Ordering::Relaxed), regret),
                Ordering::Relaxed,
            );
        }
    }

    /// The current strategy of one row of a decision, into `out[..actions]`.
    fn current_row(&self, decision: &Decision, row: usize, out: &mut [f64]) {
        let k = decision.actions as usize;
        let base = decision.regrets as usize + row * k;
        let mut regrets = [0i32; MAX_ACTIONS];
        for (a, regret) in regrets[..k].iter_mut().enumerate() {
            *regret = self.regrets[base + a].load(Ordering::Relaxed);
        }
        regret_matching(&regrets[..k], &mut out[..k]);
    }

    fn strategy_walk(&self, node: u32, seat: usize, deal: &Deal, rng: &mut ChaCha8Rng) {
        let Node::Decision(decision) = self.game.node(node) else {
            // A terminal, or the node that deals the flop.
            return;
        };
        debug_assert_eq!(decision.round, Round::Preflop);
        let children = self.game.children(&decision);
        if decision.actor as usize != seat {
            for &child in children {
                self.strategy_walk(child, seat, deal, rng);
            }
            return;
        }
        let k = decision.actions as usize;
        let row = deal.row(&decision, seat);
        let mut strategy = [0.0; MAX_ACTIONS];
        self.current_row(&decision, row, &mut strategy);
        let base = decision.strategy as usize + row * k;
        for (a, &probability) in strategy[..k].iter().enumerate() {
            let sum = &self.strategy[base + a];
            let value = f64::from_bits(sum.load(Ordering::Relaxed)) + probability;
            sum.store(value.to_bits(), Ordering::Relaxed);
        }
        let action = sample(rng, &strategy[..k]);
        self.strategy_walk(children[action], seat, deal, rng);
    }

    /// The regret pass of `seat` below `node`, which the walk reached by `line` after the flop
    /// and by none before it; sets the regrets it finds aside in `pending`.
    fn regret_walk(
        &self,
        node: u32,
        seat: usize,
        line: Option<&Line>,
        deal: &Deal,
        rng: &mut ChaCha8Rng,
        pending: &mut Pending,
    ) -> f64 {
        match self.game.node(node) {
            Node::Terminal { index } => {
                debug_assert!(line.is_none(), "a preflop end after the flop");
                self.game
                    .payoff(self.game.terminal(index), seat, &deal.ranks)
            }
            Node::PostflopTerminal { index } => {
                let line = line.expect("a postflop end is reached by the flop of a line");
                let terminal = line.terminal(self.game.postflop_terminal(index));
                self.game.payoff(&terminal, seat, &deal.ranks)
            }
            Node::Chance { child } => self.regret_walk(child, seat, line, deal, rng, pending),
            Node::Flop { line, child } => {
                let line = self.game.line(line);
                self.regret_walk(child, seat, Some(line), deal, rng, pending)
            }
            Node::Decision(decision) => {
                debug_assert_eq!(line.is_none(), decision.round == Round::Preflop);
                let actor = match line {
                    None => decision.actor,
                    Some(line) => line.seat(decision.actor),
                } as usize;
                let k = decision.actions as usize;
                let row = deal.row(&decision, actor);
                let mut strategy = [0.0; MAX_ACTIONS];
                self.current_row(&decision, row, &mut strategy);
                let children = self.game.children(&decision);
                if actor != seat {
                    let action = sample(rng, &strategy[..k]);
                    return self.regret_walk(children[action], seat, line, deal, rng, pending);
                }
                let mut values = [0.0; MAX_ACTIONS];
                let mut value = 0.0;
                for a in 0..k {
                    values[a] = self.regret_walk(children[a], seat, line, deal, rng, pending);
                    value += strategy[a] * values[a];
                }
                let base = decision.regrets as usize + row * k;
                let found = values[..k].iter().map(|&v| v - value);
                pending.extend((base..base + k).zip(found));
                value
            }
        }
    }

    /// The current strategy of one row of a decision: its class before the flop, its bucket
    /// after. `out` has one entry per action.
    pub fn current_strategy(&self, decision: &Decision, row: usize, out: &mut [f64]) {
        assert_eq!(out.len(), decision.actions as usize);
        self.current_row(decision, row, out);
    }

    /// The average strategy of one class at a preflop decision: its strategy sums normalised,
    /// or uniform for a class never reached. `out` has one entry per action.
    pub fn average_strategy(&self, decision: &Decision, class: usize, out: &mut [f64]) {
        assert_eq!(decision.round, Round::Preflop, "only preflop is averaged");
        let k = decision.actions as usize;
        assert_eq!(out.len(), k);
        let base = decision.strategy as usize + class * k;
        let mut total = 0.0;
        for (a, value) in out.iter_mut().enumerate() {
            *value = f64::from_bits(self.strategy[base + a].load(Ordering::Relaxed)).max(0.0);
            total += *value;
        }
        if total > 0.0 {
            out.iter_mut().for_each(|value| *value /= total);
        } else {
            out.fill(1.0 / k as f64);
        }
    }

    /// Every regret, in the game's row order.
    pub fn regrets(&self) -> Vec<i32> {
        self.regrets
            .iter()
            .map(|r| r.load(Ordering::Relaxed))
            .collect()
    }

    /// Every strategy sum, in the game's row order.
    pub fn strategy_sums(&self) -> Vec<f64> {
        self.strategy
            .iter()
            .map(|s| f64::from_bits(s.load(Ordering::Relaxed)))
            .collect()
    }

    /// Puts the solver at `iterations` with these regrets and strategy sums, as a checkpoint
    /// saved them. Panics if a length is not the game's.
    pub fn restore(&mut self, iterations: u64, regrets: &[i32], strategy: &[f64]) {
        assert_eq!(regrets.len(), self.regrets.len(), "regrets of another game");
        assert_eq!(
            strategy.len(),
            self.strategy.len(),
            "strategy sums of another game"
        );
        for (to, &from) in self.regrets.iter().zip(regrets) {
            to.store(from, Ordering::Relaxed);
        }
        for (to, &from) in self.strategy.iter().zip(strategy) {
            to.store(from.to_bits(), Ordering::Relaxed);
        }
        self.iterations = iterations;
    }

    /// The abstraction the solver plays on.
    pub fn abstraction(&self) -> &dyn CardAbstraction {
        self.abstraction
    }

    /// The regrets and strategy sums as they are stored, for a checkpoint to read and write a
    /// piece at a time.
    pub(crate) fn cells(&self) -> (&[AtomicI32], &[AtomicU64]) {
        (&self.regrets, &self.strategy)
    }

    /// Sets the iterations run, once a checkpoint has written every cell.
    pub(crate) fn set_iterations(&mut self, iterations: u64) {
        self.iterations = iterations;
    }

    /// Puts every regret and strategy sum back to zero and the iterations to 0, as
    /// [`Solver::new`] leaves them.
    pub(crate) fn clear(&mut self) {
        self.regrets
            .iter()
            .for_each(|r| r.store(0, Ordering::Relaxed));
        let zero = 0f64.to_bits();
        self.strategy
            .iter()
            .for_each(|s| s.store(zero, Ordering::Relaxed));
        self.iterations = 0;
    }
}

#[cfg(test)]
mod tests;
