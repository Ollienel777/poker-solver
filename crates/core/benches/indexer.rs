//! Benchmarks for the hand indexer, which the abstraction calls billions of times.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use pk_core::{CardSet, HandIndexer};

/// A fixed, spread-out sample of river hands: two hole cards and a board of five.
fn sample_hands(count: usize) -> Vec<[CardSet; 2]> {
    let mut hands = Vec::with_capacity(count);
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        // SplitMix64 step.
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ z >> 31) % 52
    };
    while hands.len() < count {
        let mut hole = 0u64;
        while hole.count_ones() < 2 {
            hole |= 1 << next();
        }
        let mut board = 0u64;
        while board.count_ones() < 5 {
            let card = 1 << next();
            if card & hole == 0 {
                board |= card;
            }
        }
        hands.push([CardSet::from_bits(hole), CardSet::from_bits(board)]);
    }
    hands
}

fn bench_indexer(c: &mut Criterion) {
    let indexer = HandIndexer::hold_em(5);
    let hands = sample_hands(10_000);
    c.bench_function("index 10k river hands", |b| {
        b.iter(|| {
            let mut sum = 0u64;
            for hand in &hands {
                sum = sum.wrapping_add(indexer.index(black_box(hand)));
            }
            sum
        })
    });
    let indexes: Vec<u64> = hands.iter().map(|hand| indexer.index(hand)).collect();
    c.bench_function("unindex 10k river hands", |b| {
        b.iter(|| {
            let mut sum = 0u64;
            for &index in &indexes {
                sum = sum.wrapping_add(indexer.unindex(1, black_box(index))[1].bits());
            }
            sum
        })
    });
}

criterion_group!(benches, bench_indexer);
criterion_main!(benches);
