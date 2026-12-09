//! Close matches for the top bar's suggestions (JD-112 D-05): the optimal
//! string alignment distance (a swap of two neighbouring letters counts as
//! one edit), giving up as soon as the limit is passed, and the words of a
//! word list within the limit of a typed word.

/// Shortest word that is ever corrected, in characters.
pub const MIN_WORD_CHARS: usize = 4;

/// Most close words kept for one typed word.
pub const MAX_CLOSE_WORDS: usize = 5;

/// The edits allowed for a typed word: none under 4 characters, one for 4
/// to 7, two for 8 or more.
#[must_use]
pub fn max_edits(word: &[char]) -> usize {
    match word.len() {
        0..MIN_WORD_CHARS => 0,
        MIN_WORD_CHARS..=7 => 1,
        _ => 2,
    }
}

/// The optimal string alignment distance between `a` and `b`, or `limit + 1`
/// once it is certain to be above `limit`.
#[must_use]
pub fn distance(a: &[char], b: &[char], limit: usize) -> usize {
    let over = limit + 1;
    if a.len().abs_diff(b.len()) > limit {
        return over;
    }
    let mut before: Vec<usize> = Vec::new();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut current = vec![i; b.len() + 1];
        let mut best = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut value = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                value = value.min(before[j - 2] + 1);
            }
            current[j] = value;
            best = best.min(value);
        }
        if best > limit {
            return over;
        }
        before = previous;
        previous = current;
    }
    previous[b.len()].min(over)
}

/// The words of `words` (each with the number of entries holding it)
/// within the edits allowed for `typed`, and not `typed` itself, closest
/// first, then the most used, at most [`MAX_CLOSE_WORDS`]. A word still
/// being typed (`typing`) is compared with each word's beginnings one
/// character shorter, as long and one longer than it; a whole word with
/// whole words. `typed` is in lower case, as the word list is.
#[must_use]
pub fn close_words<'a>(typed: &str, typing: bool, words: &'a [(String, i64)]) -> Vec<&'a str> {
    let mut found = close_candidates(typed, typing, words);
    found.truncate(MAX_CLOSE_WORDS);
    found
}

/// Every word [`close_words`] would choose from, in the same order and
/// without its limit, so the caller can leave some out before applying
/// the limit (JD-116: words not in the projects searched).
#[must_use]
pub fn close_candidates<'a>(typed: &str, typing: bool, words: &'a [(String, i64)]) -> Vec<&'a str> {
    let typed: Vec<char> = typed.chars().collect();
    let limit = max_edits(&typed);
    if limit == 0 {
        return Vec::new();
    }
    let mut found: Vec<(usize, i64, &str)> = Vec::new();
    for (word, count) in words {
        let chars: Vec<char> = word.chars().collect();
        let edits = if typing {
            [typed.len() - 1, typed.len(), typed.len() + 1]
                .into_iter()
                .filter(|&n| n > 0 && n <= chars.len())
                .map(|n| distance(&typed, &chars[..n], limit))
                .min()
                .unwrap_or(limit + 1)
        } else {
            distance(&typed, &chars, limit)
        };
        if (1..=limit).contains(&edits) && chars != typed {
            found.push((edits, -count, word));
        }
    }
    found.sort_unstable();
    found.into_iter().map(|(_, _, word)| word).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(a: &str, b: &str, limit: usize) -> usize {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        distance(&a, &b, limit)
    }

    fn list(words: &[(&str, i64)]) -> Vec<(String, i64)> {
        words.iter().map(|(w, n)| ((*w).to_owned(), *n)).collect()
    }

    #[test]
    fn distances_count_edits_and_a_swap_as_one() {
        assert_eq!(d("release", "release", 2), 0);
        assert_eq!(d("relase", "release", 2), 1, "a letter left out");
        assert_eq!(d("releasse", "release", 2), 1, "a letter added");
        assert_eq!(d("relaese", "release", 2), 1, "two letters swapped");
        assert_eq!(d("rekease", "release", 2), 1, "a letter changed");
        assert_eq!(d("rlaese", "release", 2), 2);
        assert_eq!(d("", "abc", 3), 3);
        assert_eq!(d("café", "cafe", 1), 1, "characters, not bytes");
    }

    #[test]
    fn distances_stop_above_the_limit() {
        assert_eq!(d("release", "approval", 2), 3, "limit + 1");
        assert_eq!(d("ab", "abcdef", 1), 2, "lengths alone");
        assert_eq!(d("abcd", "wxyz", 1), 2);
    }

    #[test]
    fn short_words_are_never_corrected() {
        let chars = |w: &str| w.chars().collect::<Vec<_>>();
        assert_eq!(max_edits(&chars("abc")), 0);
        assert_eq!(max_edits(&chars("abcd")), 1);
        assert_eq!(max_edits(&chars("abcdefg")), 1);
        assert_eq!(max_edits(&chars("abcdefgh")), 2);
        let words = list(&[("cat", 1), ("car", 1)]);
        assert_eq!(close_words("cag", false, &words), Vec::<&str>::new());
    }

    #[test]
    fn whole_words_match_whole_words() {
        let words = list(&[
            ("release", 3),
            ("releases", 9),
            ("relapse", 1),
            ("lease", 1),
        ]);
        // "relase": one edit from release and relapse, two from releases.
        assert_eq!(close_words("relase", false, &words), ["release", "relapse"]);
        // Eight letters allow two edits; the closest come first: a swap
        // gives releases, a letter left out release, two edits relapse.
        assert_eq!(
            close_words("releasse", false, &words),
            ["releases", "release", "relapse"]
        );
    }

    #[test]
    fn a_word_being_typed_matches_beginnings() {
        let words = list(&[("tailscale", 4), ("tailwind", 1), ("approval", 2)]);
        // "tailsc" is a beginning of tailscale: no edit, so not a close
        // match (the prefix step finds it); "tialsc" is one swap away.
        assert_eq!(close_words("tailsc", true, &words), Vec::<&str>::new());
        assert_eq!(close_words("tialsc", true, &words), ["tailscale"]);
        assert_eq!(close_words("aprov", true, &words), ["approval"]);
        // As a whole word, "aprov" is three edits from approval.
        assert_eq!(close_words("aprov", false, &words), Vec::<&str>::new());
    }

    #[test]
    fn at_most_five_words_closest_then_most_used() {
        let words = list(&[
            ("mode", 1),
            ("node", 9),
            ("code", 5),
            ("more", 2),
            ("move", 3),
            ("mole", 4),
            ("modes", 8),
            ("model", 7),
        ]);
        assert_eq!(close_words("mxde", false, &words), ["mode"]);
        let found = close_words("mode", false, &words);
        assert_eq!(found.len(), MAX_CLOSE_WORDS);
        assert_eq!(found, ["node", "modes", "model", "code", "mole"]);
        // Without the limit: every word within one edit, in the same order.
        assert_eq!(
            close_candidates("mode", false, &words),
            ["node", "modes", "model", "code", "mole", "move", "more"]
        );
    }
}
