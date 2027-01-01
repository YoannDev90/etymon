//! How close two symbols are, when they are not identical.
//!
//! Each symbol carries the smallest token hashes of its body: a bottom-k sketch.
//! Comparing two sketches estimates the Jaccard similarity of the token sets
//! without storing the sets themselves.

/// How many token hashes a sketch keeps.
pub const SKETCH: usize = 16;

/// Below this similarity, two symbols are not the same symbol.
pub const THRESHOLD: f32 = 0.6;

/// Below this many distinct tokens, small symbols resemble each other by accident.
pub const MIN_TOKENS: usize = 8;

/// Builds a sketch from the token hashes of one symbol.
#[must_use]
pub fn sketch(mut hashes: Vec<u64>) -> Vec<u64> {
    hashes.sort_unstable();
    hashes.dedup();
    hashes.truncate(SKETCH);
    hashes
}

/// Estimates the Jaccard similarity of two token sets.
///
/// The sample is the smallest hashes of the union: those are exactly the ones both
/// sketches are guaranteed to contain, so membership is decidable.
#[must_use]
pub fn jaccard(left: &[u64], right: &[u64]) -> f32 {
    if left.len() < MIN_TOKENS || right.len() < MIN_TOKENS {
        return 0.0;
    }

    let mut union: Vec<u64> = left.iter().chain(right).copied().collect();
    union.sort_unstable();
    union.dedup();
    let sample = &union[..union.len().min(SKETCH)];

    let shared = sample
        .iter()
        .filter(|hash| left.binary_search(hash).is_ok() && right.binary_search(hash).is_ok())
        .count();

    shared as f32 / sample.len() as f32
}

/// Estimates how much of `left` is inside `right`.
///
/// Jaccard punishes a right-hand side that holds more than the left one, and that
/// is exactly the case for a symbol and the parts it became: two halves of one
/// function hold twice as many tokens as the function did. Containment asks the
/// question a split asks — how much of it is explained — over the same sample of
/// the union, so it stays an estimate of the sets rather than of the sketches.
#[must_use]
pub fn containment(left: &[u64], right: &[u64]) -> f32 {
    if left.is_empty() || right.len() < MIN_TOKENS {
        return 0.0;
    }
    let mut union: Vec<u64> = left.iter().chain(right).copied().collect();
    union.sort_unstable();
    union.dedup();
    let sample = &union[..union.len().min(SKETCH)];
    let mine = sample
        .iter()
        .filter(|hash| left.binary_search(hash).is_ok());
    let mut total = 0usize;
    let mut shared = 0usize;
    for hash in mine {
        total += 1;
        if right.binary_search(hash).is_ok() {
            shared += 1;
        }
    }
    if total == 0 {
        return 0.0;
    }
    shared as f32 / total as f32
}
