//! Spelling suggestions.

/// The candidate closest to `name`, if it is close enough to be a typo: one
/// edit for names of up to four characters, two for longer ones.
pub fn closest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    candidates
        .into_iter()
        .map(|candidate| (edit_distance(name, candidate), candidate))
        .filter(|(distance, candidate)| {
            *distance <= if candidate.chars().count() <= 4 { 1 } else { 2 }
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

/// Up to `count` names close to `name`, the closest first: typos as in
/// `closest`, then names that hold it or are part of it. Only what follows the
/// last `::` is compared.
pub fn closest_names<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    count: usize,
) -> Vec<&'a str> {
    let last = |name: &'a str| name.rsplit("::").next().unwrap_or_default();
    let wanted = Wanted::new(name);
    let mut ranked: Vec<(usize, usize, &str)> = Vec::new();
    for (index, candidate) in candidates.into_iter().enumerate() {
        if let Some(rank) = wanted.rank(last(candidate))
            && !ranked.iter().any(|(_, _, known)| *known == candidate)
        {
            ranked.push((rank, index, candidate));
        }
    }
    ranked.sort();
    ranked.truncate(count);
    ranked.into_iter().map(|(_, _, name)| name).collect()
}

/// Whether a word of so many characters is worth looking for inside of others.
/// Shorter ones are part of too many. In Chinese and the like, two characters
/// can be a word.
fn is_telling(word: &str, chars: usize) -> bool {
    chars >= if word.is_ascii() { 3 } else { 2 }
}

/// A name that others are compared with.
pub(crate) struct Wanted {
    lower: String,
    chars: usize,
    letters: u64,
}

/// Bits for the characters of a word, without case. All that are not ASCII
/// share one. 0 for a character that stands between words.
const LETTERS: [u64; 256] = {
    let mut bits = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let bit = match byte as u8 {
            letter @ (b'a'..=b'z' | b'A'..=b'Z') => letter.to_ascii_lowercase() - b'a',
            digit @ b'0'..=b'9' => 26 + digit - b'0',
            b'_' => 36,
            0..=0x7F => 64,
            _ => 37,
        };
        if bit < 64 {
            bits[byte] = 1 << bit;
        }
        byte += 1;
    }
    bits
};

fn letters(word: &str) -> u64 {
    word.bytes()
        .fold(0, |set, byte| set | LETTERS[usize::from(byte)])
}

impl Wanted {
    pub fn new(name: &str) -> Self {
        let lower = name.to_lowercase();
        Self {
            chars: lower.chars().count(),
            letters: letters(&lower),
            lower,
        }
    }

    /// The words of a text for which it makes sense to ask for the rank. These
    /// are few, as a word needs similar letters. Short parts of the name are
    /// left out.
    pub fn candidates<'a>(&self, text: &'a str) -> Vec<&'a str> {
        let mut found = Vec::new();
        let (mut start, mut letters) = (0, 0);
        // A break at the end closes the last word.
        for (at, byte) in text.bytes().chain(*b" ").enumerate() {
            match LETTERS[usize::from(byte)] {
                0 => {
                    if letters != 0 && self.may_be_like(at - start, letters) {
                        found.push(&text[start..at]);
                    }
                    start = at + 1;
                    letters = 0;
                }
                letter => letters |= letter,
            }
        }
        found
    }

    fn may_be_like(&self, length: usize, letters: u64) -> bool {
        /// Two edits change up to four letters.
        const MAX_OTHER_LETTERS: u32 = 4;
        let wanted = self.lower.len();
        if length + 2 < wanted && length * 2 < wanted {
            return false;
        }
        let has_all = self.letters & !letters == 0 || letters & !self.letters == 0;
        has_all || (letters ^ self.letters).count_ones() <= MAX_OTHER_LETTERS
    }

    /// The lower, the more alike. `None` if the names have little in common.
    pub fn rank(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        let chars = name.chars().count();
        let apart = chars.abs_diff(self.chars);
        let limit = if chars <= 4 { 1 } else { 2 };
        // Far apart in length means far apart.
        let distance = (apart <= limit)
            .then(|| edit_distance(&self.lower, &name))
            .filter(|distance| *distance <= limit);
        let is_part =
            |part: &str, whole: &str, chars| is_telling(part, chars) && whole.contains(part);
        distance.or_else(|| {
            let is_part =
                is_part(&self.lower, &name, self.chars) || is_part(&name, &self.lower, chars);
            is_part.then_some(3 + apart)
        })
    }
}

/// Insertions, deletions, substitutions and swaps of neighbours, ignoring
/// ASCII case.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_ascii_lowercase().chars().collect();
    let b: Vec<char> = b.to_ascii_lowercase().chars().collect();
    let mut before_last = Vec::new();
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let substitution = last[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut best = substitution.min(last[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before_last[j - 2] + 1);
            }
            row.push(best);
        }
        before_last = std::mem::replace(&mut last, row);
    }
    last[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_that_has_a_rank_is_not_passed_over() {
        let words = [
            "open",
            "opne",
            "pen",
            "reopen",
            "OPEN",
            "opened",
            "op",
            "Reader",
            "raeder",
            "read",
            "get_object_or_404",
            "get_objct_or_404",
            "aget_object",
            "注文",
            "注文を",
            "x1",
            "x2",
        ];
        for name in words {
            let wanted = Wanted::new(name);
            for word in words {
                // Only short parts of a name are left out on purpose.
                if wanted.rank(word).is_some() && word.len() * 2 >= name.len() {
                    assert_eq!(wanted.candidates(word), [word], "for {name}");
                }
            }
        }
    }

    #[test]
    fn typos_match_and_other_names_do_not() {
        let names = ["read", "outline", "search", "env"];
        for (typo, expected) in [
            ("outlin", "outline"),
            ("serach", "search"),
            ("Search", "search"),
            ("raed", "read"),
            ("envv", "env"),
        ] {
            assert_eq!(closest(typo, names), Some(expected), "{typo}");
        }
        for other in ["", "main.rs", "red.c", "src", "文件", "outlines.rs"] {
            assert_eq!(closest(other, names), None, "{other}");
        }
    }
}
