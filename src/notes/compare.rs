//! What differs between two texts, line by line.

use std::collections::HashMap;

use crate::diff::patch::{FilePatch, Op};

/// With more changes than this, the texts have too little in common to look for it.
const MAX_CHANGES: usize = 1500;

/// Compares the old lines with the new ones. The numbers are those of their first
/// lines in the file.
pub fn compare(old: &[&str], old_start: usize, new: &[&str], new_start: usize) -> FilePatch {
    let lines = steps(old, new).into_iter().map(|step| match step {
        Step::Same(line) => (Op::Context, new[line]),
        Step::Removed(line) => (Op::Removed, old[line]),
        Step::Added(line) => (Op::Added, new[line]),
    });
    FilePatch::of_lines(lines, old_start, new_start)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Position among the new lines.
    Same(usize),
    Removed(usize),
    Added(usize),
}

/// The fewest changes that lead from one to the other, after Myers.
fn steps(old: &[&str], new: &[&str]) -> Vec<Step> {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old_rest, new_rest) = (&old[start..], &new[start..]);
    let pairs = old_rest.iter().rev().zip(new_rest.iter().rev());
    let end = pairs.take_while(|(a, b)| a == b).count();
    let old_part = &old_rest[..old_rest.len() - end];
    let new_part = &new_rest[..new_rest.len() - end];
    let middle = match changes(old_part, new_part) {
        Some(steps) => steps,
        None => {
            let removed = (0..old_part.len()).map(Step::Removed);
            removed
                .chain((0..new_part.len()).map(Step::Added))
                .collect()
        }
    };
    let middle = middle.into_iter().map(|step| match step {
        Step::Same(line) => Step::Same(start + line),
        Step::Removed(line) => Step::Removed(start + line),
        Step::Added(line) => Step::Added(start + line),
    });
    let same = |range: std::ops::Range<usize>| range.map(Step::Same);
    same(0..start)
        .chain(middle)
        .chain(same(new.len() - end..new.len()))
        .collect()
}

fn changes(old: &[&str], new: &[&str]) -> Option<Vec<Step>> {
    let (n, m) = (old.len().cast_signed(), new.len().cast_signed());
    let max = (old.len() + new.len()).min(MAX_CHANGES).cast_signed();
    let at = |k: isize| (k + max + 1).cast_unsigned();
    // The furthest old line on each diagonal, for each number of changes.
    let mut furthest = vec![0; at(max + 1) + 1];
    let mut history: Vec<Vec<isize>> = Vec::new();
    let goes_down = |furthest: &[isize], k: isize, d: isize| {
        k == -d || (k != d && furthest[at(k - 1)] < furthest[at(k + 1)])
    };
    let mut found = None;
    'search: for d in 0..=max {
        history.push(furthest[at(-d - 1)..=at(d + 1)].to_vec());
        for k in (-d..=d).step_by(2) {
            let mut x = match goes_down(&furthest, k, d) {
                true => furthest[at(k + 1)],
                false => furthest[at(k - 1)] + 1,
            };
            let mut y = x - k;
            while x < n && y < m && old[x.cast_unsigned()] == new[y.cast_unsigned()] {
                x += 1;
                y += 1;
            }
            furthest[at(k)] = x;
            if x >= n && y >= m {
                found = Some(d);
                break 'search;
            }
        }
    }
    let mut steps = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..=found?).rev() {
        let before = &history[d.cast_unsigned()];
        let value = |k: isize| before[(k + d + 1).cast_unsigned()];
        let k = x - y;
        let is_down = k == -d || (k != d && value(k - 1) < value(k + 1));
        let from = if is_down { k + 1 } else { k - 1 };
        let (start_x, start_y) = match d {
            0 => (0, 0),
            _ => (value(from), value(from) - from),
        };
        let after = match (d, is_down) {
            (0, _) => (0, 0),
            (_, true) => (start_x, start_y + 1),
            (_, false) => (start_x + 1, start_y),
        };
        while x > after.0 && y > after.1 {
            x -= 1;
            y -= 1;
            steps.push(Step::Same(y.cast_unsigned()));
        }
        if d > 0 {
            steps.push(match is_down {
                true => Step::Added(start_y.cast_unsigned()),
                false => Step::Removed(start_x.cast_unsigned()),
            });
        }
        (x, y) = (start_x, start_y);
    }
    steps.reverse();
    Some(steps)
}

/// The lines of `new` that have most in common with the old ones, as positions of
/// the first one and of the one after the last. `None` if that is little.
pub fn closest(old: &[&str], new: &[&str]) -> Option<(usize, usize)> {
    // Lines with more text say more.
    let weight = |line: &str| line.trim().chars().count();
    let total: usize = old.iter().map(|line| weight(line)).sum();
    let mut left: HashMap<&str, isize> = HashMap::new();
    for line in old {
        *left.entry(line).or_default() += 1;
    }
    let length = old.len().min(new.len());
    let mut shared = 0;
    let mut best = (0, 0);
    for (end, line) in new.iter().enumerate() {
        if let Some(count) = left.get_mut(line) {
            shared += if *count > 0 { weight(line) } else { 0 };
            *count -= 1;
        }
        if end >= length
            && let line = new[end - length]
            && let Some(count) = left.get_mut(line)
        {
            *count += 1;
            shared -= if *count > 0 { weight(line) } else { 0 };
        }
        if shared > best.0 {
            best = (shared, (end + 1).saturating_sub(length));
        }
    }
    let (shared, start) = best;
    if shared * 3 < total || shared == 0 {
        return None;
    }
    // There can be more lines now. What only stands beside them is no part of it.
    let room = length / 2 + 10;
    let from = start.saturating_sub(room);
    let to = (start + length + room).min(new.len());
    // The shortest part that has as many of the old lines. A lone `}` further down
    // is not the one that belongs to it.
    let is_same = |step: &Step| matches!(step, Step::Same(_));
    let same = |from: usize, to: usize| {
        let steps = steps(old, &new[from..to]).into_iter();
        steps.filter(is_same).count()
    };
    let most = same(from, to);
    let last = bisect(from, to, |to| same(from, to) == most);
    let first = last - bisect(0, last - from, |length| same(last - length, last) == most);
    let steps = steps(old, &new[first..last]);
    let lead = steps.iter().take_while(|step| !is_same(step)).count();
    let trail = steps.iter().rev().take_while(|step| !is_same(step));
    // Something else is likely to stand where the other old lines were.
    Some((
        first.saturating_sub(lead).max(from),
        (last + trail.count()).min(to),
    ))
}

/// The lowest number for which this holds, as it does for `high` and all above the
/// lowest.
fn bisect(mut low: usize, mut high: usize, holds: impl Fn(usize) -> bool) -> usize {
    while low < high {
        let middle = usize::midpoint(low, high);
        match holds(middle) {
            true => high = middle,
            false => low = middle + 1,
        }
    }
    low
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<&str> {
        text.split_whitespace().collect()
    }

    /// Applies the steps, which has to give the new text, and counts the changes.
    fn check(old: &[&str], new: &[&str]) -> usize {
        let (mut taken, mut made, mut changes) = (0, Vec::new(), 0);
        for step in steps(old, new) {
            match step {
                Step::Same(line) => {
                    assert_eq!((line, old[taken]), (made.len(), new[line]));
                    made.push(new[line]);
                    taken += 1;
                }
                Step::Removed(line) => {
                    assert_eq!(line, taken);
                    taken += 1;
                    changes += 1;
                }
                Step::Added(line) => {
                    assert_eq!(line, made.len());
                    made.push(new[line]);
                    changes += 1;
                }
            }
        }
        assert_eq!((taken, &made[..]), (old.len(), new));
        changes
    }

    #[test]
    fn the_fewest_changes_are_found() {
        for (old, new, changes) in [
            ("", "", 0),
            ("a", "", 1),
            ("", "a b", 2),
            ("a b c", "a b c", 0),
            ("a b c", "a x c", 2),
            ("a b c a b b a", "c b a b a c", 5),
            ("a b c d", "b c d e", 2),
        ] {
            assert_eq!(check(&lines(old), &lines(new)), changes, "{old} | {new}");
        }
    }

    #[test]
    fn any_two_texts_can_be_compared() {
        let mut seed = 1_u32;
        let mut text = |length: u32| -> Vec<&'static str> {
            let mut next = || {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 16) % 4
            };
            let line = |n| ["a", "b", "c", "d"][n as usize];
            (0..length).map(|_| line(next())).collect()
        };
        for length in 0..60 {
            check(&text(length), &text(60 - length));
        }
        // More changes than are looked for.
        let old = vec!["x"; MAX_CHANGES];
        let new = vec!["y"; MAX_CHANGES];
        assert_eq!(check(&old, &new), 2 * MAX_CHANGES);
    }

    #[test]
    fn the_closest_lines_are_those_with_most_in_common() {
        let file = lines("x } one two new three } y one }");
        assert_eq!(closest(&lines("one two three }"), &file), Some((2, 7)));
        assert_eq!(closest(&lines("seven eight }"), &file), None);
        assert_eq!(closest(&lines("one"), &[]), None);
    }
}
