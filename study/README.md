# Study cheat sheets

Two standalone HTML pages for quick lookups at the table. Open either file in a browser; they need no server and no build step.

| File | Covers |
| --- | --- |
| `cash_cheatsheet.html` | 8-max NLH cash: RFI, vs Open, vs 3-Bet, Limps & Squeeze, Postflop, 3-Bet Pots, Reads & HUD. Toggle between the straddle game and the no-straddle game (top bar, or press `g`) |
| `mtt_cheatsheet.html` | 8-max MTT before the money: RFI, vs Open, Push/Fold, Bounty Calc, Notes. Regular, Bounty and PKO formats, with structure, stage and effective stack controls |

Both pages share the same layout: one 13x13 grid per spot, a hand lookup (type a hand anywhere), and keyboard shortcuts listed in the top bar.

**These are not solver output.** Apart from the push/fold charts, the ranges are reasoned estimates written by hand in a chat session (Nov to Dec 2026). They are meant to be replaced by this solver's results; see [Replacing the estimates](#replacing-the-estimates). Nothing in this folder is a reference fixture, and no test reads it.

## Games

| Page | Game | Matches |
| --- | --- | --- |
| Cash, straddle game | $0.10/$0.20/$0.40 mandatory UTG straddle, $0.10 ante from every seat, $40 stacks, 5% rake capped at $1.20, no flop no drop | Config D exactly: 200bb, 2bb UTG straddle, 0.5bb ante from every seat, 5% capped at 6bb |
| Cash, no-straddle game | $0.05/$0.10, $0.05 ante from every seat, $20 stacks, 5% rake capped at $0.60 | None of A to D: it is config B (200bb, no straddle) with D's 0.5bb ante added |
| MTT | 8-max, SB 0.5, BB 1, BB ante 1 (2.5bb in the pot preflop), effective stack 5 to 100bb | Out of scope for the brief |

The cash page writes sizes in dollars, and in the straddle game it counts sizes in straddles (1 straddle = 2bb), so "2.5x" there is 5bb.

## Where each part came from

### Cash page

| Part | Source |
| --- | --- |
| RFI, vs Open, Limps & Squeeze ranges | Estimates. The 3-bet ranges were widened on 2026-11-28 after a review found them 2 to 3 points too tight, especially from the cold callers and the closing seat |
| vs 3-Bet | Estimated continue ranges by 3-bettor width, then calls added or removed until each spot folds near a target (66 to 75% vs tight 3-bettors, 45 to 60% vs wider ones), ranked by equity against the 3-bettor's range from a 169x169 equity table |
| Baseline VPIP/PFR on the Reads tab | Simulation of 400k hands with all eight seats playing the charts (about 20.5/16 straddle, 20/16.5 no straddle) |
| Postflop tab | Pot, SPR and rake numbers are computed. The c-bet table is a heuristic, not solver output |
| 3-Bet Pots tab | Ported from the Flowker repo's 3-bet pot flowchart (exploitative, for live pools). One change: its "SPR > 15" split became "SPR > 7", where three 75%-pot bets get the stacks in, because 3-bet pots here have SPR 3.5 to 4.5 (straddle game) or 6.5 to 8 (no straddle) |
| Reads & HUD | Heuristic ranges and exploits |

### MTT page

| Part | Source |
| --- | --- |
| Push/Fold | **Computed.** Nash push/fold for 8-max with a BB ante, solved in the page by fictitious play (250 iterations, step 2/(t+2), within about 1% of a 3,000-iteration reference). Assumes equal stacks and no overcalls. Bounty value and a risk premium enter the payoffs |
| Equity table (both pages) | 169x169 hand-class equities, Monte Carlo with 20k samples per pair using the `eval7` Python package, one representative combo per class against the other class's range. Spot checks: AA vs KK 81.8%, AKs vs QQ 46.4% |
| RFI and vs Open | Estimates, partly recalibrated (see below). The BB defend targets at 20 to 30bb (74 to 88%) were checked; the 30bb+ targets (52 to 72%) are extrapolated |
| Bounty model | Chips are valued as their share of the prize pool plus the bounties still to be won. Bounty format: one knockout is worth 1/(1 + f) starting stacks, f being the field left. PKO: 0.6m/(1 + sqrt(f)) for a bounty m times the starting one (the cash half, plus the half added to your own head counted at 20%). A simulation confirmed that the PKO bounty money still on heads falls as sqrt(f) |
| Stage, structure and format adjustments | Rules of thumb on top of the estimates, labelled as such in the page |

**Recalibration, 2026-11-29.** Twelve spots were looked at in GTO Wizard's free 8-max MTT solutions (chip EV, BB ante) in a browser, and the aggregate frequencies were compared with this page. The comparison was read from the page's chart by a script, so under [reference/README.md](../reference/README.md)'s rules it is not reference data and is not recorded here hand by hand. The totals that drove the changes:

| Spot | GTO Wizard | This page before | After |
| --- | --- | --- | --- |
| BB defends vs UTG 2x open, 20bb | 74% | 22% | 75% |
| BB defends vs BTN 2x open, 20bb | 88% | 66% | 88% |
| BTN opens, 20bb | 41.5% | 50.8% (20 to 30bb bucket) | 45% |
| SB plays when folded to, 20bb | 85% (55% limp) | 57% | 75% |
| UTG / BTN / SB, 10bb (shove plus min-raise) | 16.9 / 39.1 / 77.5% | 16.1 / 41.5 / 72.5% (push only) | unchanged |
| UTG opens, 20bb and 40bb; BTN opens, 40bb | 17.2, 17.5, 52% | 16.3, 16.7, 51.4% | composition changed, totals kept |

## Replacing the estimates

The cash pages hold their ranges as range strings inside the HTML (`S_RESP`, `GAMES.str`, `GAMES.ns` in `cash_cheatsheet.html`). Once M8 solves config D, a small export step could write those strings, or a JSON file the page reads, from the preflop solution, so a range fix is a re-solve rather than a hand edit. Two things the page needs that the solver would have to provide:

- Per-seat RFI, vs Open (3-bet / call / fold by responder), vs 3-Bet (4-bet / call / fold) and iso-raise ranges, as frequencies per hand class. The page currently shows pure actions; mixed frequencies would need a small change to how cells are coloured.
- The no-straddle game needs a fifth config (B with a 0.5bb ante from every seat) if it is to be solved; it is not one of A to D.

The postflop c-bet table could be replaced by aggregate reports over a flop subset once the solver can run batches, which D25 leaves out of M5b.

## GTOpen

[GTOpen](https://github.com/MatthewPDingle/GTOpen) (Apache-2.0) is an open-source NLHE solver with a multiway preflop lab that models a UTG straddle, per-seat or BB antes and a capped rake, plus heads-up postflop CFR on CPU or CUDA. Reviewed on 2026-12-01 from its docs, not run. Possibly useful here as an **external comparison binary for M7 and M8** (preflop), the way D18 uses postflop-solver for postflop. Adopting it in any role is a decision for a `type: decision` issue and docs/DECISIONS.md, not something this note settles.

Points from its docs that bear on this project's open work:

- **Algorithm defaults.** DCFR with α=1.5, β=0, γ=2 and alternating updates; CFR+ and predictive CFR+ are selectable. 16-bit compressed regret and strategy storage is its default (here it is an option, D23).
- **Multiway preflop.** It does not solve multiway pots to the river. Flop leaves are priced by an equity-realisation model, and heads-up leaves get a correction from a small net trained on exact flop solves, refreshed every 50 iterations against the current ranges. Its pre-solved charts exist only for the 2bb UTG straddle at eight players.
- **Its own caveats.** Its preflop rake model is not validated against GTO Wizard or real games. Its learned flop values were trained on limped pots up to 14bb, single-raised up to 30bb and 3-bet pots up to 104bb; one straddle stays inside that, though the newer straddle types have not been scored against exact flop solves.
- **Speed.** A flop tree of about 1.35 million nodes uses about 7.6GB of GPU memory and reaches 0.3% of the pot in about 7 to 11 s on an RTX 3090 (its postflop performance doc, 2026-09-07).
- **Process.** An `AGENTS.md` for coding agents, frozen benchmark workloads with keep/discard logs per optimisation, and tests that pin saved games bit for bit.

Its code is Apache-2.0, so the AGPL rule in CLAUDE.md does not apply to it, but CLAUDE.md's rule to implement algorithms from papers still does.
