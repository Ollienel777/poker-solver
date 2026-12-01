//! A perfect index over hands up to suit relabelling, street by street.
//!
//! A hand here is cards dealt in rounds. Within a round the order of the cards does not matter;
//! between rounds it does. Two hands are *isomorphic* when one relabelling of the suits maps each
//! round's cards of the one onto the same round's cards of the other. They play exactly alike, so
//! the abstraction keeps one entry for each class.
//!
//! [`HandIndexer`] numbers the classes of each round from 0 with no gaps, and maps a number back to
//! one hand of its class. The abstraction buckets a hold'em hand by its hole cards and the cards on
//! the board, whichever street each came on, so [`HandIndexer::hold_em`] makes the hole cards one
//! round and the board another. Its classes number 169 preflop, 1,286,792 on the flop, 13,960,050
//! on the turn and 123,156,254 on the river. Dealing the flop, the turn and the river as rounds of
//! their own would number 55,190,538 classes on the turn and 2,428,287,420 on the river instead.
//!
//! # How the index is built
//!
//! Look at one suit at a time. A suit's cards in a hand are a set of ranks in each round, the sets
//! disjoint, and its *shape* is the number of cards it holds in each round. Among the suits of one
//! shape, the rank sets are numbered by their colex rank: the first round's set among the 13 ranks,
//! the next round's among the ranks the first left free, and so on, combined in mixed radix with
//! the first round least significant. That number is the suit's *suit index*.
//!
//! Relabelling the suits only permutes the four (shape, suit index) pairs, so a hand's class is
//! the multiset of its pairs. Sort the suits by shape, most cards in the earliest round first. The
//! sorted shapes are the hand's *configuration*, and each configuration owns a block of consecutive
//! indexes. Within a block, the suits of one shape form a group whose suit indexes are a multiset,
//! numbered by the combinatorial number system with repetition, and the groups' numbers are
//! combined in mixed radix, the first group least significant.
//!
//! # References
//!
//! - Waugh, *A Fast and Optimal Hand Isomorphism Algorithm*, AAAI Workshop on Computer Poker and
//!   Imperfect Information Games (2013): the suit index by colex rank round by round, the multiset
//!   index of the suits that share a shape, and configurations as blocks of the index.

use crate::card::{CardSet, NUM_CARDS, NUM_RANKS, NUM_SUITS};
use crate::isomorphism::SuitPermutation;

/// The most rounds an indexer handles.
pub const MAX_ROUNDS: usize = 4;

/// The number of cards a suit holds in each round. Rounds after the one indexed hold 0.
type Shape = [u8; MAX_ROUNDS];

/// The clubs, one bit for each rank: bit `4 * rank` of a [`CardSet`].
const CLUBS: u64 = 0x1_1111_1111_1111;

/// The bits of a suit index in a suit's sort key. A suit index is below the number of ways to
/// split 13 ranks among the rounds and the ranks left over, at most 13! / (3! 3! 3! 2! 2!).
const SUIT_INDEX_BITS: u32 = 36;

/// Where a suit's [`shape_code`] starts in its sort key, above its suit index and the suit.
const SHAPE_SHIFT: u32 = SUIT_INDEX_BITS + 2;

/// `BINOMIAL[n][k]` is the number of ways to choose `k` of `n` ranks.
const BINOMIAL: [[u64; NUM_RANKS + 1]; NUM_RANKS + 1] = {
    let mut table = [[0; NUM_RANKS + 1]; NUM_RANKS + 1];
    let mut n = 0;
    while n <= NUM_RANKS {
        table[n][0] = 1;
        let mut k = 1;
        while k <= n {
            table[n][k] = table[n - 1][k - 1] + if k < n { table[n - 1][k] } else { 0 };
            k += 1;
        }
        n += 1;
    }
    table
};

/// A perfect index over the classes of isomorphic hands, for each round of a deal.
///
/// Round `r`'s index counts every card dealt up to and including round `r`. Indexes run from 0 to
/// [`size`](HandIndexer::size) − 1 with no gaps, [`index`](HandIndexer::index) gives every hand of
/// a class the same one, and [`unindex`](HandIndexer::unindex) gives back the class's canonical
/// hand, whose index is the one asked for.
#[derive(Debug, Clone)]
pub struct HandIndexer {
    cards_per_round: Vec<u8>,
    rounds: Vec<Round>,
}

/// The configurations of one round.
#[derive(Debug, Clone)]
struct Round {
    /// In index order: each owns the indexes from its offset up to the next one's.
    configurations: Vec<Configuration>,
    /// Each configuration's [`configuration_key`] and position in `configurations`, sorted by
    /// key.
    keys: Vec<(u64, u32)>,
    size: u64,
}

/// The shapes of the four suits, sorted, and the block of indexes of the hands that have them.
#[derive(Debug, Clone)]
struct Configuration {
    /// Most cards in the earliest round first.
    shapes: [Shape; NUM_SUITS],
    /// The first index of the block.
    offset: u64,
    /// The runs of suits with the same shape, in suit order.
    groups: Vec<Group>,
}

/// A run of suits with the same shape in a [`Configuration`].
#[derive(Debug, Clone)]
struct Group {
    /// The position of its first suit among the sorted suits.
    first: usize,
    /// The number of suits.
    len: usize,
    /// The number of suit indexes of the shape.
    suit_indexes: u64,
    /// The number of multisets of `len` suit indexes: the group's radix.
    count: u64,
}

impl HandIndexer {
    /// An indexer for a deal of `cards_per_round[r]` cards in round `r`.
    ///
    /// # Panics
    ///
    /// If there are no rounds or more than [`MAX_ROUNDS`], a round deals no cards, or the rounds
    /// deal more than 52 cards between them.
    pub fn new(cards_per_round: &[u8]) -> HandIndexer {
        assert!(
            (1..=MAX_ROUNDS).contains(&cards_per_round.len()),
            "an indexer has 1 to {MAX_ROUNDS} rounds"
        );
        assert!(
            cards_per_round.iter().all(|&cards| cards > 0),
            "every round deals a card"
        );
        assert!(
            cards_per_round.iter().map(|&c| c as usize).sum::<usize>() <= NUM_CARDS,
            "the rounds deal more than {NUM_CARDS} cards"
        );
        let rounds = (0..cards_per_round.len())
            .map(|round| Round::new(&cards_per_round[..=round]))
            .collect();
        HandIndexer {
            cards_per_round: cards_per_round.to_vec(),
            rounds,
        }
    }

    /// The indexer of hold'em hands with `board_cards` cards on the board: the two hole cards are
    /// round 0 and the board, unless it is empty, is round 1, whatever street each of its cards
    /// came on. The street's classes are those of the last round.
    ///
    /// # Panics
    ///
    /// If `board_cards` is not 0, 3, 4 or 5.
    pub fn hold_em(board_cards: u8) -> HandIndexer {
        match board_cards {
            0 => HandIndexer::new(&[2]),
            3..=5 => HandIndexer::new(&[2, board_cards]),
            _ => panic!("a hold'em board holds 0, 3, 4 or 5 cards, not {board_cards}"),
        }
    }

    /// The number of cards dealt in each round.
    pub fn cards_per_round(&self) -> &[u8] {
        &self.cards_per_round
    }

    pub fn num_rounds(&self) -> usize {
        self.rounds.len()
    }

    /// The number of classes of hands dealt up to and including `round`.
    pub fn size(&self, round: usize) -> u64 {
        self.rounds[round].size
    }

    /// The index of the hand that holds `rounds[r]` in round `r`, among the hands dealt up to
    /// round `rounds.len() - 1`.
    ///
    /// # Panics
    ///
    /// If there are no rounds or more than the indexer has, a round holds a number of cards other
    /// than its own, or two rounds share a card.
    pub fn index(&self, rounds: &[CardSet]) -> u64 {
        self.index_and_relabelling(rounds).0
    }

    /// The index of the hand, as [`index`](HandIndexer::index) gives it, and a relabelling of the
    /// suits that maps each of its rounds onto the same round of the canonical hand that
    /// [`unindex`](HandIndexer::unindex) gives for that index.
    ///
    /// # Panics
    ///
    /// As [`index`](HandIndexer::index).
    pub fn index_and_relabelling(&self, rounds: &[CardSet]) -> (u64, SuitPermutation) {
        self.check(rounds);
        // One key for each suit: its shape code, then its suit index counted down, then the suit.
        // Sorted from the largest down, they give the canonical order: most cards in the earliest
        // round first, and within a shape the lower suit index first. Ties between two keys'
        // first parts are suits holding the same ranks in every round, and either order maps the
        // hand onto the canonical hand.
        let mut keys = [0u64; NUM_SUITS];
        for (suit, key) in keys.iter_mut().enumerate() {
            let (shape, index) = suit_index(rounds, suit as u8);
            let countdown = (1 << SUIT_INDEX_BITS) - 1 - index;
            *key = (shape_code(&shape) as u64) << SHAPE_SHIFT | countdown << 2 | suit as u64;
        }
        sort_descending(&mut keys);
        let table = &self.rounds[rounds.len() - 1];
        let configuration = table.find(configuration_key(
            keys.map(|key| (key >> SHAPE_SHIFT) as u16),
        ));

        let suit_index_of =
            |key: u64| (1 << SUIT_INDEX_BITS) - 1 - ((key >> 2) & ((1 << SUIT_INDEX_BITS) - 1));
        let mut index = 0;
        let mut radix = 1;
        for group in &configuration.groups {
            let members = &keys[group.first..group.first + group.len];
            index += radix * multiset_rank(members.iter().map(|&key| suit_index_of(key)));
            radix *= group.count;
        }

        let mut images = [0; NUM_SUITS];
        for (position, &key) in keys.iter().enumerate() {
            images[(key & 3) as usize] = position as u8;
        }
        (configuration.offset + index, SuitPermutation::new(images))
    }

    /// The canonical hand of index `index` among the hands dealt up to and including `round`: its
    /// cards in each round, with the rounds after `round` empty.
    ///
    /// The canonical hand gives its suits out in the canonical order: clubs to the suit with the
    /// most cards in the earliest round, and so on.
    ///
    /// # Panics
    ///
    /// If `round` is not one of the indexer's rounds or `index` is not below its
    /// [`size`](HandIndexer::size).
    pub fn unindex(&self, round: usize, index: u64) -> [CardSet; MAX_ROUNDS] {
        let table = &self.rounds[round];
        assert!(
            index < table.size,
            "index {index} is not below the {} of round {round}",
            table.size
        );
        let position = table
            .configurations
            .partition_point(|configuration| configuration.offset <= index)
            - 1;
        let configuration = &table.configurations[position];

        let mut rest = index - configuration.offset;
        let mut suit_indexes = [0u64; NUM_SUITS];
        for group in &configuration.groups {
            let rank = rest % group.count;
            rest /= group.count;
            multiset_unrank(
                rank,
                group.suit_indexes,
                &mut suit_indexes[group.first..group.first + group.len],
            );
        }

        let mut hand = [CardSet::EMPTY; MAX_ROUNDS];
        for suit in 0..NUM_SUITS {
            let shape = configuration.shapes[suit];
            let mut index = suit_indexes[suit];
            let mut used = 0u16;
            for (r, cards) in hand.iter_mut().enumerate().take(round + 1) {
                let count = shape[r] as usize;
                let choices = BINOMIAL[NUM_RANKS - used.count_ones() as usize][count];
                let ranks = colex_unrank(index % choices, count, used);
                index /= choices;
                *cards = *cards | spread(ranks, suit as u8);
                used |= ranks;
            }
        }
        hand
    }

    fn check(&self, rounds: &[CardSet]) {
        assert!(
            (1..=self.rounds.len()).contains(&rounds.len()),
            "a hand of {} rounds for an indexer of {}",
            rounds.len(),
            self.rounds.len()
        );
        let mut seen = CardSet::EMPTY;
        for (round, (&cards, &count)) in rounds.iter().zip(&self.cards_per_round).enumerate() {
            assert!(
                cards.len() == count as usize,
                "round {round} holds {} cards, {count} expected",
                cards.len()
            );
            assert!(!seen.intersects(cards), "round {round} repeats a card");
            seen = seen | cards;
        }
    }
}

/// The number of hands isomorphic to the one that holds `rounds[r]` in round `r`, itself
/// included: 24 divided by the number of relabellings that keep every round as it is.
///
/// A relabelling keeps every round as it is exactly when it only exchanges suits that hold the
/// same ranks in every round, so it is 24 over the product of the factorials of the sizes of the
/// classes of such suits.
pub fn class_size(rounds: &[CardSet]) -> u32 {
    assert!(rounds.len() <= MAX_ROUNDS, "more than {MAX_ROUNDS} rounds");
    let mut suits = [[0u16; MAX_ROUNDS]; NUM_SUITS];
    for (suit, ranks) in suits.iter_mut().enumerate() {
        for (round, &cards) in rounds.iter().enumerate() {
            ranks[round] = rank_mask(cards, suit as u8);
        }
    }
    suits.sort_unstable();
    let mut symmetries = 1;
    let mut run = 1;
    for suit in 1..NUM_SUITS {
        if suits[suit] == suits[suit - 1] {
            run += 1;
            symmetries *= run;
        } else {
            run = 1;
        }
    }
    24 / symmetries
}

impl Round {
    /// The configurations of the hands dealt `cards_per_round[r]` cards in round `r`.
    fn new(cards_per_round: &[u8]) -> Round {
        let mut left = Shape::default();
        left[..cards_per_round.len()].copy_from_slice(cards_per_round);
        let candidates = shapes_within(cards_per_round);
        let mut all = Vec::new();
        let mut shapes = [Shape::default(); NUM_SUITS];
        configurations(&candidates, 0, left, &mut shapes, &mut all);

        let mut configurations = Vec::with_capacity(all.len());
        let mut offset = 0u64;
        for shapes in all {
            assert!(
                shapes
                    .iter()
                    .all(|shape| suit_indexes(shape) < 1 << SUIT_INDEX_BITS),
                "a suit index fits in {SUIT_INDEX_BITS} bits"
            );
            let mut groups: Vec<Group> = Vec::new();
            for (position, shape) in shapes.iter().enumerate() {
                match groups.last_mut() {
                    Some(group) if shapes[group.first] == *shape => group.len += 1,
                    _ => groups.push(Group {
                        first: position,
                        len: 1,
                        suit_indexes: suit_indexes(shape),
                        count: 0,
                    }),
                }
            }
            let mut size = 1u64;
            for group in &mut groups {
                group.count =
                    u64::try_from(choose(group.suit_indexes + group.len as u64 - 1, group.len))
                        .expect("a group's count fits in 64 bits");
                size = size
                    .checked_mul(group.count)
                    .expect("a configuration's size fits in 64 bits");
            }
            configurations.push(Configuration {
                shapes,
                offset,
                groups,
            });
            offset = offset
                .checked_add(size)
                .expect("a round's size fits in 64 bits");
        }

        let mut keys: Vec<(u64, u32)> = configurations
            .iter()
            .enumerate()
            .map(|(position, configuration)| {
                let key = configuration_key(configuration.shapes.map(|shape| shape_code(&shape)));
                (key, position as u32)
            })
            .collect();
        keys.sort_unstable();
        Round {
            configurations,
            keys,
            size: offset,
        }
    }

    /// The configuration of the given [`configuration_key`].
    fn find(&self, key: u64) -> &Configuration {
        let position = self
            .keys
            .binary_search_by_key(&key, |&(key, _)| key)
            .expect("every sorted set of shapes that deals the round's cards is a configuration");
        &self.configurations[self.keys[position].1 as usize]
    }
}

/// Every shape that fits in one suit and in the rounds' cards, most cards in the earliest round
/// first.
fn shapes_within(cards_per_round: &[u8]) -> Vec<Shape> {
    let mut shapes = vec![Shape::default()];
    for (round, &cards) in cards_per_round.iter().enumerate() {
        shapes = shapes
            .into_iter()
            .flat_map(|shape| {
                (0..=cards).map(move |count| {
                    let mut longer = shape;
                    longer[round] = count;
                    longer
                })
            })
            .filter(|shape| shape.iter().map(|&c| c as usize).sum::<usize>() <= NUM_RANKS)
            .collect();
    }
    shapes.sort_unstable_by(|a, b| b.cmp(a));
    shapes
}

/// Adds to `all`, in order, every way to give suits `suit` and later a shape each, no shape
/// before the previous suit's in the order of `candidates`, so that they hold `left` between them.
fn configurations(
    candidates: &[Shape],
    suit: usize,
    left: Shape,
    shapes: &mut [Shape; NUM_SUITS],
    all: &mut Vec<[Shape; NUM_SUITS]>,
) {
    if suit == NUM_SUITS {
        if left == Shape::default() {
            all.push(*shapes);
        }
        return;
    }
    for &shape in candidates {
        if suit > 0 && shape > shapes[suit - 1] {
            continue;
        }
        if shape.iter().zip(&left).any(|(&count, &left)| count > left) {
            continue;
        }
        let mut rest = left;
        for (rest, &count) in rest.iter_mut().zip(&shape) {
            *rest -= count;
        }
        shapes[suit] = shape;
        configurations(candidates, suit + 1, rest, shapes, all);
    }
}

/// A shape as a number: four bits for each round's count, the first round's highest, so that
/// shapes compare as their codes do.
fn shape_code(shape: &Shape) -> u16 {
    shape
        .iter()
        .fold(0, |code, &count| code << 4 | count as u16)
}

/// A configuration's key: the shape codes of its suits, in order, side by side.
fn configuration_key(codes: [u16; NUM_SUITS]) -> u64 {
    codes.iter().enumerate().fold(0, |key, (position, &code)| {
        key | (code as u64) << (16 * position)
    })
}

/// Sorts four keys from the largest down, with the five comparisons of a sorting network.
fn sort_descending(keys: &mut [u64; NUM_SUITS]) {
    for (i, j) in [(0, 1), (2, 3), (0, 2), (1, 3), (1, 2)] {
        if keys[i] < keys[j] {
            keys.swap(i, j);
        }
    }
}

/// The number of suit indexes of `shape`: the ways to give a suit that many ranks in each round.
fn suit_indexes(shape: &Shape) -> u64 {
    let mut free = NUM_RANKS;
    let mut count = 1;
    for &cards in shape {
        count *= BINOMIAL[free][cards as usize];
        free -= cards as usize;
    }
    count
}

/// Suit `suit`'s shape in `rounds`, and its suit index.
fn suit_index(rounds: &[CardSet], suit: u8) -> (Shape, u64) {
    let mut shape = Shape::default();
    let mut index = 0;
    let mut radix = 1;
    let mut used = 0u16;
    for (round, &cards) in rounds.iter().enumerate() {
        let ranks = rank_mask(cards, suit);
        let count = ranks.count_ones() as usize;
        shape[round] = count as u8;
        index += radix * colex_rank(ranks, used);
        radix *= BINOMIAL[NUM_RANKS - used.count_ones() as usize][count];
        used |= ranks;
    }
    (shape, index)
}

/// The colex rank of the set `ranks` among the sets of its size drawn from the ranks not in
/// `used`: with the ranks renumbered `p_1 < p_2 < …` among the free ones, the sum of
/// `C(p_i, i)`.
fn colex_rank(ranks: u16, used: u16) -> u64 {
    let mut rank = 0;
    let mut rest = ranks;
    let mut i = 1;
    while rest != 0 {
        let r = rest.trailing_zeros();
        let position = r - (used & ((1 << r) - 1)).count_ones();
        rank += BINOMIAL[position as usize][i];
        rest &= rest - 1;
        i += 1;
    }
    rank
}

/// The set of `count` ranks, none in `used`, whose [`colex_rank`] is `rank`.
fn colex_unrank(mut rank: u64, count: usize, used: u16) -> u16 {
    let mut positions = 0u16;
    let mut upper = NUM_RANKS - used.count_ones() as usize;
    for i in (1..=count).rev() {
        // The largest position below `upper` whose binomial is at most what is left.
        let mut position = i - 1;
        while position + 1 < upper && BINOMIAL[position + 1][i] <= rank {
            position += 1;
        }
        rank -= BINOMIAL[position][i];
        positions |= 1 << position;
        upper = position;
    }
    // The free ranks in order, keeping those whose position is in `positions`.
    let mut ranks = 0;
    let mut position = 0;
    for r in 0..NUM_RANKS {
        if used & (1 << r) == 0 {
            if positions & (1 << position) != 0 {
                ranks |= 1 << r;
            }
            position += 1;
        }
    }
    ranks
}

/// `C(n, k)`, exactly, for the small `k` of a group of suits.
fn choose(n: u64, k: usize) -> u128 {
    let k = k as u64;
    if k > n {
        return 0;
    }
    if k == 1 {
        return n as u128;
    }
    if n < 1 << 15 && k <= NUM_SUITS as u64 {
        // The running product stays below n^4 < 2^60, so 64 bits hold it; 128-bit division is
        // several times slower.
        let mut result: u64 = 1;
        for i in 0..k {
            result = result * (n - i) / (i + 1);
        }
        return result as u128;
    }
    let mut result: u128 = 1;
    for i in 0..k {
        result = result * (n - i) as u128 / (i + 1) as u128;
    }
    result
}

/// The rank of a multiset of suit indexes among the multisets of its size, given the indexes in
/// increasing order `x_0 <= x_1 <= …`: the sum of `C(x_i + i, i + 1)`, the combinatorial number
/// system on the distinct values `x_i + i`.
fn multiset_rank(increasing: impl Iterator<Item = u64>) -> u64 {
    let mut previous = 0;
    let rank: u128 = increasing
        .enumerate()
        .map(|(i, x)| {
            debug_assert!(
                x >= previous,
                "the suit indexes are not in increasing order"
            );
            previous = x;
            choose(x + i as u64, i + 1)
        })
        .sum();
    u64::try_from(rank).expect("a multiset's rank fits in 64 bits")
}

/// Writes to `out`, in increasing order, the multiset of suit indexes below `suit_indexes` whose
/// [`multiset_rank`] is `rank`.
fn multiset_unrank(mut rank: u64, suit_indexes: u64, out: &mut [u64]) {
    // The values `x_i + i` are distinct and below `suit_indexes + len - 1`; find them from the
    // largest down, each the largest whose binomial is at most what is left.
    let mut upper = suit_indexes + out.len() as u64 - 1;
    for i in (0..out.len()).rev() {
        let k = i + 1;
        let (mut low, mut high) = (i as u64, upper - 1);
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if choose(middle, k) <= rank as u128 {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        rank -= choose(low, k) as u64;
        out[i] = low - i as u64;
        upper = low;
    }
}

/// The ranks of suit `suit`'s cards in `cards`, one bit for each rank.
fn rank_mask(cards: CardSet, suit: u8) -> u16 {
    // The suit's cards sit at bits 4 × rank. Halve the gaps between them three times, then join
    // the two bytes.
    let mut x = (cards.bits() >> suit) & CLUBS;
    x = (x | (x >> 3)) & 0x0303_0303_0303_0303;
    x = (x | (x >> 6)) & 0x000F_000F_000F_000F;
    x = (x | (x >> 12)) & 0x0000_00FF_0000_00FF;
    x = (x | (x >> 24)) & 0xFFFF;
    x as u16
}

/// The cards of suit `suit` whose ranks are in `ranks`: the inverse of [`rank_mask`].
fn spread(ranks: u16, suit: u8) -> CardSet {
    let mut x = ranks as u64;
    x = (x | (x << 24)) & 0x0000_00FF_0000_00FF;
    x = (x | (x << 12)) & 0x000F_000F_000F_000F;
    x = (x | (x << 6)) & 0x0303_0303_0303_0303;
    x = (x | (x << 3)) & CLUBS;
    CardSet::from_bits(x << suit)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::card::Card;
    use crate::combo::{Combo, HandClass, NUM_CLASSES, NUM_COMBOS};
    use crate::isomorphism::{NUM_SUIT_PERMUTATIONS, SuitGroup};

    fn cards(s: &str) -> CardSet {
        s.parse().unwrap()
    }

    fn rounds(spec: &[&str]) -> Vec<CardSet> {
        spec.iter().map(|s| cards(s)).collect()
    }

    /// Every way to choose `count` cards from `from`, in increasing order of the bits.
    fn subsets(from: CardSet, count: usize) -> Vec<CardSet> {
        let cards: Vec<Card> = from.iter().collect();
        let mut out = Vec::new();
        let mut chosen = Vec::with_capacity(count);
        fn walk(
            cards: &[Card],
            start: usize,
            count: usize,
            chosen: &mut Vec<Card>,
            out: &mut Vec<CardSet>,
        ) {
            if chosen.len() == count {
                out.push(chosen.iter().copied().collect());
                return;
            }
            for i in start..cards.len() {
                chosen.push(cards[i]);
                walk(cards, i + 1, count, chosen, out);
                chosen.pop();
            }
        }
        walk(&cards, 0, count, &mut chosen, &mut out);
        out
    }

    /// Whether one relabelling maps every round of `a` onto the same round of `b`.
    fn isomorphic(a: &[CardSet], b: &[CardSet]) -> bool {
        a.len() == b.len()
            && SuitPermutation::all().any(|p| a.iter().zip(b).all(|(&x, &y)| p.apply_set(x) == y))
    }

    #[test]
    fn the_rank_masks_gather_and_spread_a_suits_cards() {
        let set = cards("As2sTs5h");
        assert_eq!(rank_mask(set, 3), 1 << 12 | 1 | 1 << 8);
        assert_eq!(rank_mask(set, 2), 1 << 3);
        assert_eq!(rank_mask(set, 0), 0);
        for bits in [
            0u64,
            1,
            CardSet::FULL.bits(),
            0x0123_4567_89AB_CDEF & CardSet::FULL.bits(),
        ] {
            let set = CardSet::from_bits(bits);
            let mut back = CardSet::EMPTY;
            for suit in 0..NUM_SUITS as u8 {
                let ranks = rank_mask(set, suit);
                let by_card = set
                    .iter()
                    .filter(|c| c.suit() == suit)
                    .fold(0u16, |m, c| m | 1 << c.rank());
                assert_eq!(ranks, by_card);
                back = back | spread(ranks, suit);
            }
            assert_eq!(back, set);
        }
    }

    #[test]
    fn colex_ranks_number_the_subsets_of_the_free_ranks_from_zero() {
        for used in [0u16, 0b1, 0b1_0000_0001_0010, 0b1_1111_0000_0000] {
            let free = NUM_RANKS - used.count_ones() as usize;
            for (count, &subsets) in BINOMIAL[free].iter().enumerate().take(4) {
                let mut seen = vec![false; subsets as usize];
                for ranks in 0u16..1 << NUM_RANKS {
                    if ranks & used != 0 || ranks.count_ones() as usize != count {
                        continue;
                    }
                    let rank = colex_rank(ranks, used) as usize;
                    assert!(!seen[rank], "rank {rank} twice");
                    seen[rank] = true;
                    assert_eq!(colex_unrank(rank as u64, count, used), ranks);
                }
                assert!(seen.iter().all(|&s| s));
            }
        }
    }

    #[test]
    fn multiset_ranks_number_the_multisets_from_zero() {
        for (n, k) in [(1u64, 4usize), (5, 1), (5, 2), (7, 3), (4, 4)] {
            let count = choose(n + k as u64 - 1, k) as u64;
            for rank in 0..count {
                let mut values = vec![0; k];
                multiset_unrank(rank, n, &mut values);
                assert!(values.windows(2).all(|w| w[0] <= w[1]));
                assert!(values.iter().all(|&v| v < n));
                assert_eq!(multiset_rank(values.iter().copied()), rank);
            }
        }
    }

    /// The streets' indexers, by the number of cards on the board.
    fn street(board_cards: u8) -> HandIndexer {
        HandIndexer::hold_em(board_cards)
    }

    /// Every hand of two hole cards and a board of `board_cards`, as dealt, indexed: each index
    /// must be hit exactly as often as its class's size says, which makes the index a perfect hash
    /// of the classes, and must give back a hand that indexes to it.
    fn check_every_hand(board_cards: u8) {
        let indexer = street(board_cards);
        let mut hits = vec![0u32; indexer.size(1) as usize];
        let boards = subsets(CardSet::FULL, board_cards as usize);
        for combo in Combo::all() {
            for &board in &boards {
                if !board.intersects(combo.cards()) {
                    hits[indexer.index(&[combo.cards(), board]) as usize] += 1;
                }
            }
        }
        for (index, &hit) in hits.iter().enumerate() {
            let hand = indexer.unindex(1, index as u64);
            assert_eq!(indexer.index(&hand[..2]), index as u64);
            assert_eq!(hit, class_size(&hand[..2]), "index {index}, {hand:?}");
        }
    }

    #[test]
    fn the_sizes_are_waughs_counts_for_hold_em() {
        assert_eq!(street(0).size(0), 169);
        assert_eq!(street(3).size(1), 1_286_792);
        assert_eq!(street(4).size(1), 13_960_050);
        assert_eq!(street(5).size(1), 123_156_254);
        for board_cards in [3, 4, 5] {
            assert_eq!(street(board_cards).size(0), 169);
        }
        // With the flop, the turn and the river as rounds of their own.
        let dealt = HandIndexer::new(&[2, 3, 1, 1]);
        assert_eq!(dealt.size(0), 169);
        assert_eq!(dealt.size(1), 1_286_792);
        assert_eq!(dealt.size(2), 55_190_538);
        assert_eq!(dealt.size(3), 2_428_287_420);
    }

    #[test]
    fn a_board_alone_has_the_known_number_of_classes() {
        // Boards of 3, 4 and 5 cards up to suit relabelling.
        assert_eq!(HandIndexer::new(&[3]).size(0), 1_755);
        assert_eq!(HandIndexer::new(&[4]).size(0), 16_432);
        assert_eq!(HandIndexer::new(&[5]).size(0), 134_459);
    }

    #[test]
    #[should_panic(expected = "a hold'em board holds 0, 3, 4 or 5 cards, not 2")]
    fn a_board_of_two_cards_is_not_a_street() {
        HandIndexer::hold_em(2);
    }

    #[test]
    fn preflop_indexes_are_the_169_classes() {
        let indexer = street(0);
        let mut class_of_index = vec![None; NUM_CLASSES];
        for combo in Combo::all() {
            let index = indexer.index(&[combo.cards()]) as usize;
            let class = HandClass::of(combo);
            match class_of_index[index] {
                None => class_of_index[index] = Some(class),
                Some(seen) => assert_eq!(seen, class, "{combo} shares index {index}"),
            }
        }
        assert!(class_of_index.iter().all(Option::is_some));
        for index in 0..169 {
            let hand = indexer.unindex(0, index);
            assert_eq!(indexer.index(&hand[..1]), index);
        }
        let total: u32 = (0..169)
            .map(|i| class_size(&indexer.unindex(0, i)[..1]))
            .sum();
        assert_eq!(total as usize, NUM_COMBOS);
    }

    #[test]
    fn every_flop_hand_lands_on_an_index_as_often_as_its_class_is_large() {
        check_every_hand(3);
    }

    #[test]
    fn turn_and_river_indexes_round_trip_on_a_sample() {
        let dealt = HandIndexer::new(&[2, 3, 1, 1]);
        for (indexer, round) in [
            (street(4), 1),
            (street(5), 1),
            (dealt.clone(), 2),
            (dealt, 3),
        ] {
            let size = indexer.size(round);
            let step = size / 50_000 + 1;
            for index in (0..size).step_by(step as usize).chain([size - 1]) {
                let hand = indexer.unindex(round, index);
                assert_eq!(indexer.index(&hand[..round + 1]), index);
                for (r, cards) in hand.iter().enumerate() {
                    let count = if r <= round {
                        indexer.cards_per_round()[r]
                    } else {
                        0
                    };
                    assert_eq!(cards.len(), count as usize);
                }
            }
        }
    }

    #[test]
    fn the_canonical_hand_gives_its_suits_out_in_order() {
        let indexer = HandIndexer::new(&[2, 3, 1, 1]);
        let hand = rounds(&["AhKh", "2h7d9c", "Ts", "3d"]);
        let index = indexer.index(&hand);
        let canonical = indexer.unindex(3, index);
        // Hearts hold both hole cards, so they become clubs. Diamonds, a flop card and the
        // river, come before clubs, a flop card alone, which become hearts. Spades, the turn
        // alone, come last.
        assert_eq!(canonical[..4], rounds(&["AcKc", "2c7d9h", "Ts", "3d"])[..]);

        // On the river's indexer the board is one round: diamonds and clubs hold two board
        // cards each, diamonds the lower ranks first, and spades one.
        let river = street(5);
        let hand = rounds(&["AhKh", "2h7d9cTs3d"]);
        let canonical = river.unindex(1, river.index(&hand));
        assert_eq!(canonical[..2], rounds(&["AcKc", "2c3d7d9hTs"])[..]);
    }

    #[test]
    fn the_relabelling_maps_a_hand_onto_its_canonical_hand() {
        let dealt = HandIndexer::new(&[2, 3, 1, 1]);
        for (indexer, spec) in [
            (&dealt, &["AhKh", "2h7d9c", "Ts", "3d"][..]),
            (&street(3), &["7c7d", "7h2s2c"]),
            (&street(4), &["5s4s", "AsKsQsJs"]),
            (&street(5), &["Ad2c", "3h4h5h6c7d"]),
            (&street(0), &["Ad2c"]),
        ] {
            let hand = rounds(spec);
            let (index, relabelling) = indexer.index_and_relabelling(&hand);
            let canonical = indexer.unindex(hand.len() - 1, index);
            for (round, &cards) in hand.iter().enumerate() {
                assert_eq!(relabelling.apply_set(cards), canonical[round]);
            }
        }
    }

    #[test]
    fn a_class_size_is_24_over_the_symmetries_of_the_hand() {
        for spec in [
            &["AhKh", "2h7d9c", "Ts", "3d"][..],
            &["AsKs"],
            &["AsKd"],
            &["AsAd"],
            &["AsAd", "2c2h3c"],
            &["5s4s", "AsKsQs", "Js"],
            &["5s4s", "AsKsQsJs"],
        ] {
            let hand = rounds(spec);
            let symmetries = hand
                .iter()
                .fold(SuitGroup::full(), |group, &cards| {
                    group.intersection(SuitGroup::stabilizer(cards))
                })
                .order();
            assert_eq!(
                class_size(&hand) as usize,
                NUM_SUIT_PERMUTATIONS / symmetries
            );
        }
    }

    #[test]
    #[should_panic(expected = "round 1 holds 2 cards, 3 expected")]
    fn a_round_with_the_wrong_number_of_cards_is_rejected() {
        street(3).index(&rounds(&["AsKs", "2c3c"]));
    }

    #[test]
    #[should_panic(expected = "round 1 repeats a card")]
    fn rounds_that_share_a_card_are_rejected() {
        street(3).index(&rounds(&["AsKs", "As2c3c"]));
    }

    #[test]
    #[should_panic(expected = "a hand of 3 rounds for an indexer of 2")]
    fn a_hand_of_too_many_rounds_is_rejected() {
        street(3).index(&rounds(&["AsKs", "2c3c4c", "5c"]));
    }

    #[test]
    #[should_panic(expected = "is not below")]
    fn an_index_past_the_end_is_rejected() {
        let indexer = street(3);
        indexer.unindex(1, indexer.size(1));
    }

    #[test]
    #[ignore = "slow"]
    fn every_turn_hand_lands_on_an_index_as_often_as_its_class_is_large() {
        check_every_hand(4);
    }

    /// Every river index unindexed and indexed again, with the class sizes summing to the number
    /// of river hands as dealt, 1,326 × C(50, 5).
    #[test]
    #[ignore = "slow"]
    fn every_river_index_round_trips_and_the_classes_cover_every_hand() {
        let indexer = street(5);
        let mut total = 0u64;
        for index in 0..indexer.size(1) {
            let hand = indexer.unindex(1, index);
            assert_eq!(indexer.index(&hand[..2]), index);
            total += class_size(&hand[..2]) as u64;
        }
        assert_eq!(total, 1_326 * 2_118_760);
    }

    /// A river hand with the board split as dealt: the hole cards, the flop, the turn and the
    /// river.
    fn any_hand() -> impl Strategy<Value = Vec<CardSet>> {
        Just((0..NUM_CARDS).collect::<Vec<usize>>())
            .prop_shuffle()
            .prop_map(|deck| {
                let mut next = deck.into_iter().map(Card::from_index);
                [2, 3, 1, 1]
                    .iter()
                    .map(|&count| (&mut next).take(count).collect())
                    .collect()
            })
    }

    /// The hand with `board_cards` of its board cards, as the street's indexer takes it.
    fn street_hand(dealt: &[CardSet], board_cards: u8) -> Vec<CardSet> {
        let board = dealt[1..]
            .iter()
            .fold(CardSet::EMPTY, |board, &cards| board | cards);
        let board: CardSet = board.iter().take(board_cards as usize).collect();
        if board_cards == 0 {
            vec![dealt[0]]
        } else {
            vec![dealt[0], board]
        }
    }

    fn any_permutation() -> impl Strategy<Value = SuitPermutation> {
        (0..NUM_SUIT_PERMUTATIONS).prop_map(SuitPermutation::from_index)
    }

    proptest! {
        #[test]
        fn suit_isomorphic_hands_share_an_index(
            board_cards in prop::sample::select(vec![0u8, 3, 4, 5]),
            dealt in any_hand(),
            rounds in 1..=4usize,
            p in any_permutation(),
        ) {
            let dealt_indexer = HandIndexer::new(&[2, 3, 1, 1]);
            for (indexer, hand) in [
                (street(board_cards), street_hand(&dealt, board_cards)),
                (dealt_indexer, dealt[..rounds].to_vec()),
            ] {
                let round = hand.len() - 1;
                let image: Vec<CardSet> = hand.iter().map(|&cards| p.apply_set(cards)).collect();
                let index = indexer.index(&hand);
                prop_assert_eq!(indexer.index(&image), index);
                prop_assert_eq!(class_size(&image), class_size(&hand));

                let canonical = indexer.unindex(round, index);
                prop_assert!(isomorphic(&hand, &canonical[..=round]));
                let (_, relabelling) = indexer.index_and_relabelling(&hand);
                for (r, &cards) in hand.iter().enumerate() {
                    prop_assert_eq!(relabelling.apply_set(cards), canonical[r]);
                }
            }
        }

        /// Two hands that are not isomorphic never share an index: a river hand and the same
        /// hand with one card swapped for another.
        #[test]
        fn hands_that_differ_by_one_card_get_different_indexes_unless_isomorphic(
            dealt in any_hand(),
            other in any_hand(),
            round in 0..2usize,
        ) {
            let indexer = street(5);
            let hand = street_hand(&dealt, 5);
            let used = hand[0] | hand[1];
            let Some(fresh) = other.iter().flat_map(|c| c.iter()).find(|&c| !used.contains(c))
            else {
                return Ok(());
            };
            let mut changed = hand.clone();
            let old = changed[round].iter().next().unwrap();
            changed[round].remove(old);
            changed[round].insert(fresh);
            let same = indexer.index(&hand) == indexer.index(&changed);
            prop_assert_eq!(same, isomorphic(&hand, &changed));
        }
    }
}
