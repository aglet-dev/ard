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
    // Shorter ones are part of too many names. In Chinese and the like, two
    // characters can be a word.
    let is_word = |part: &str, chars| chars >= if part.is_ascii() { 3 } else { 2 };
    let last = |name: &'a str| name.rsplit("::").next().unwrap_or_default();
    let wanted = name.to_lowercase();
    let length = wanted.chars().count();
    let mut ranked: Vec<(usize, usize, &str)> = Vec::new();
    for (index, candidate) in candidates.into_iter().enumerate() {
        let short = last(candidate).to_lowercase();
        let chars = short.chars().count();
        let limit = if chars <= 4 { 1 } else { 2 };
        // Far apart in length means far apart, which spares the comparison.
        let distance = (chars.abs_diff(length) <= limit)
            .then(|| edit_distance(&wanted, &short))
            .filter(|distance| *distance <= limit);
        let is_part = |part: &str, whole: &str, chars| is_word(part, chars) && whole.contains(part);
        let rank = distance.or_else(|| {
            (is_part(&wanted, &short, length) || is_part(&short, &wanted, chars))
                .then(|| 3 + chars.abs_diff(length))
        });
        if let Some(rank) = rank
            && !ranked.iter().any(|(_, _, known)| *known == candidate)
        {
            ranked.push((rank, index, candidate));
        }
    }
    ranked.sort();
    ranked.truncate(count);
    ranked.into_iter().map(|(_, _, name)| name).collect()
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
