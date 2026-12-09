//! Integer regrets, wide strategy sums and linear weighting in epochs, for Monte Carlo runs of
//! hundreds of millions of iterations.
//!
//! The functions of [`crate::regret`] store `f32` values, which stop weighing iterations as
//! documented after about 10^7 iterations (see its *Precision*). A Monte Carlo solver that runs
//! far longer stores its values as Pluribus does (Brown and Sandholm, *Superhuman AI for
//! multiplayer poker*, Science 2019, supplementary materials):
//!
//! - **Regrets are `i32`**, in the game's own unit, such as chips. A sampled regret is rounded
//!   to the nearest whole unit, halves away from zero, when it is added ([`add_regret`]); the
//!   sum saturates at `i32::MAX` and is floored at [`REGRET_FLOOR`], so an action that has done
//!   badly for a long time can still come back within a bounded number of iterations.
//! - **Strategy sums are `f64`**, which count exactly to 2^53.
//! - **Linear weighting is applied in epochs.** The run is cut into epochs of a fixed number of
//!   iterations. At the end of epoch `k`, for the first few epochs only, every regret and every
//!   strategy sum is multiplied by [`epoch_factor`]`(k) = k / (k + 1)`. An iteration of epoch `j`
//!   then carries the weight `j / (K + 1)` after epoch `K`, so epochs are weighted linearly, and
//!   once the discounted epochs are over the sums are plain. The factor is the same for every
//!   value, so it can be applied to all of them at once between iterations, with no stamp per
//!   value and no table of past factors.
//!
//! [`regret_matching`] reads integer regrets as [`crate::current_strategy`] reads `f32` ones.

/// The floor of an integer regret: Pluribus's, -310,000,000. Its chips were 1bb = 100, as this
/// solver's are.
pub const REGRET_FLOOR: i32 = -310_000_000;

/// Regret matching over integer regrets: each action in proportion to its positive regret, or
/// uniformly when no regret is positive.
///
/// ```text
/// σ(a) = R⁺(a) / Σ_b R⁺(b)    if that sum is positive
///      = 1 / actions          otherwise
/// ```
///
/// The sum is taken in `i64`, which no number of `i32` regrets a node can have overflows, and
/// each quotient in `f64`. Panics if the slices differ in length or are empty.
pub fn regret_matching(regrets: &[i32], strategy: &mut [f64]) {
    assert_eq!(
        regrets.len(),
        strategy.len(),
        "regret and strategy lengths differ"
    );
    assert!(!regrets.is_empty(), "a node has at least one action");
    let total: i64 = regrets.iter().map(|&r| i64::from(r.max(0))).sum();
    if total > 0 {
        let total = total as f64;
        for (probability, &regret) in strategy.iter_mut().zip(regrets) {
            *probability = f64::from(regret.max(0)) / total;
        }
    } else {
        strategy.fill(1.0 / regrets.len() as f64);
    }
}

/// A regret with a sampled regret added: `regret + round(sampled)`, rounded to the nearest whole
/// unit with halves away from zero, saturating at `i32::MAX` and floored at [`REGRET_FLOOR`].
///
/// Panics in a build with debug assertions if `sampled` is not finite.
pub fn add_regret(regret: i32, sampled: f64) -> i32 {
    debug_assert!(
        sampled.is_finite(),
        "sampled regret {sampled} is not finite"
    );
    // `as` saturates, so a sampled regret past the i64 range still lands at the ends.
    let sum = i64::from(regret) + sampled.round() as i64;
    sum.clamp(i64::from(REGRET_FLOOR), i64::from(i32::MAX)) as i32
}

/// A regret scaled by an epoch's factor, rounded to the nearest whole unit with halves away
/// from zero. A factor from 0 to 1 never takes a regret past its own sign or past the floor.
pub fn scale_regret(regret: i32, factor: f64) -> i32 {
    (f64::from(regret) * factor).round() as i32
}

/// The factor applied at the end of epoch `epoch`, counted from 1: `epoch / (epoch + 1)`.
///
/// Panics if `epoch` is zero.
pub fn epoch_factor(epoch: u64) -> f64 {
    assert!(epoch >= 1, "epochs are counted from 1");
    epoch as f64 / (epoch as f64 + 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regret::current_strategy;

    #[test]
    fn regret_matching_reads_integers_as_current_strategy_reads_floats() {
        let rows: [&[i32]; 6] = [
            &[3, -2, 1],
            &[0, 0],
            &[-5, -1, -7, -2],
            &[1_000_000, 1, 0],
            &[REGRET_FLOOR, 12, 12],
            &[7],
        ];
        for regrets in rows {
            let mut ours = vec![0.0; regrets.len()];
            regret_matching(regrets, &mut ours);
            let floats: Vec<f32> = regrets.iter().map(|&r| r as f32).collect();
            let mut theirs = vec![0.0f32; regrets.len()];
            current_strategy(&floats, 1, &mut theirs);
            for (a, b) in ours.iter().zip(&theirs) {
                assert!(
                    (a - f64::from(*b)).abs() < 1e-6,
                    "{regrets:?}: {ours:?} {theirs:?}"
                );
            }
            assert!((ours.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
        // Sums past the i32 range are exact.
        let mut strategy = [0.0; 2];
        regret_matching(&[i32::MAX, i32::MAX], &mut strategy);
        assert_eq!(strategy, [0.5, 0.5]);
    }

    #[test]
    fn a_sampled_regret_is_rounded_saturated_and_floored() {
        assert_eq!(add_regret(10, 2.4), 12);
        assert_eq!(add_regret(10, 2.5), 13);
        assert_eq!(add_regret(10, -2.5), 7);
        assert_eq!(add_regret(10, -0.4), 10);
        assert_eq!(add_regret(i32::MAX - 1, 5.0), i32::MAX);
        assert_eq!(add_regret(REGRET_FLOOR + 3, -10.0), REGRET_FLOOR);
        assert_eq!(add_regret(0, -1e30), REGRET_FLOOR);
        assert_eq!(add_regret(0, 1e30), i32::MAX);
    }

    #[test]
    fn scaling_rounds_and_keeps_the_sign() {
        assert_eq!(scale_regret(10, 0.5), 5);
        assert_eq!(scale_regret(3, 0.5), 2);
        assert_eq!(scale_regret(-3, 0.5), -2);
        assert_eq!(
            scale_regret(REGRET_FLOOR, epoch_factor(1)),
            REGRET_FLOOR / 2
        );
        assert_eq!(
            scale_regret(i32::MAX, epoch_factor(40)),
            (f64::from(i32::MAX) * 40.0 / 41.0).round() as i32
        );
    }

    #[test]
    fn epochs_are_weighted_linearly() {
        // After K discounted epochs, a value added in epoch j carries j / (K + 1).
        for big_k in 1..=40u64 {
            for j in 1..=big_k {
                let weight: f64 = (j..=big_k).map(epoch_factor).product();
                assert!((weight - j as f64 / (big_k + 1) as f64).abs() < 1e-12);
            }
        }
    }
}
