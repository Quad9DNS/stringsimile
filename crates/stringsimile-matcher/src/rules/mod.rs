//! Collection of rule implementations

/// Slides a window of `target` length over `input` and returns the smallest distance found,
/// together with its window. Stops at the first window within `maximum_distance`.
///
/// Moving the window by `n` bytes changes the distance by at most `2 * n`, so windows that can't
/// be within `maximum_distance` are skipped.
///
/// `input` has to be at least as long as `target`. Windows are byte based, so they are allowed to
/// start or end inside of a multi-byte character.
#[cfg(any(feature = "rules-levenshtein", feature = "rules-damerau-levenshtein"))]
fn closest_window<'a>(
    input: &'a [u8],
    target: &[u8],
    maximum_distance: u32,
    distance: impl Fn(&[u8], &[u8]) -> u32,
) -> (u32, &'a [u8]) {
    let last_start = input.len() - target.len();
    let mut start = 0;
    let mut closest = (u32::MAX, input);
    loop {
        let window = &input[start..start + target.len()];
        let res = distance(window, target);
        if res < closest.0 {
            closest = (res, window);
        }
        if res <= maximum_distance || start == last_start {
            return closest;
        }
        start = (start + (res - maximum_distance).div_ceil(2) as usize).min(last_start);
    }
}

#[cfg(feature = "rules-bitflip")]
pub mod bitflip;
#[cfg(feature = "rules-cidr")]
pub mod cidr;
#[cfg(feature = "rules-confusables")]
pub mod confusables;
#[cfg(feature = "rules-damerau-levenshtein")]
pub mod damerau_levenshtein;
#[cfg(feature = "rules-hamming")]
pub mod hamming;
#[cfg(feature = "rules-jaccard")]
pub mod jaccard;
#[cfg(feature = "rules-jaro")]
pub mod jaro;
#[cfg(feature = "rules-jaro-winkler")]
pub mod jaro_winkler;
#[cfg(feature = "rules-levenshtein")]
pub mod levenshtein;
#[cfg(feature = "rules-match-rating")]
pub mod match_rating;
#[cfg(feature = "rules-metaphone")]
pub mod metaphone;
#[cfg(feature = "rules-nysiis")]
pub mod nysiis;
#[cfg(feature = "rules-regex")]
pub mod regex;
#[cfg(feature = "rules-soundex")]
pub mod soundex;
